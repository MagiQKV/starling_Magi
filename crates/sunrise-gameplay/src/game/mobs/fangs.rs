//! Evoker fangs (`EvokerFangs`): rising out of the floor after a delay,
//! biting what stands on them for 6 damage, sinking back after 22 ticks.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::{lend_mob_synced, mob_read};
use crate::game::server_side::{ServerAtRef, acting_state::mob_key_of};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::fangs_common::{Fangs, fang_attack_pitch};
use sunrise_sim::mobs::Species;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
    key::EntityKey,
};

/// `EvokerFangs`' 0.5 x 0.8 box at `at`.
fn fangs_bounds(at: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(at.x - 0.25, at.y, at.z - 0.25),
        Vec3::new(at.x + 0.25, at.y + f64::from(0.8_f32), at.z + 0.25),
    )
}

impl ServerGame<'_> {
    pub fn add_fangs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        yaw: f32,
        delay: i32,
        owner: u32,
    ) {
        let id = self.take_entity_id();
        let uuid = sunrise_sim::save::insecure_uuid(&mut sunrise_level::random_source::entity());
        if let Some(key) = self.spawn_fangs(lp, (id, uuid), (at, yaw), Fangs::new(delay, owner)) {
            self.lan_add_joined(lp, key);
        }
    }

    /// Files `body` in the store and the fangs column as entity `id` at `at` facing `yaw`.
    pub(in crate::game) fn spawn_fangs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, uuid): (u32, [i32; 4]),
        (at, yaw): ([f64; 3], f32),
        body: Fangs,
    ) -> Option<EntityKey> {
        let entity_id = mod_api::EntityId::new(id)?;
        let position = Vec3::new(at[0], at[1], at[2]);
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::EVOKER_FANGS,
            uuid,
            position,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        let mut edit = self.edit_server_tx(lp);
        let key = edit
            .spawn(base, ColdBase::new(), fangs_bounds(position), true)
            .ok()?;
        edit.commit()?;
        lp.common.lv.bodies.fangs.insert(key, body);
        self.native_joins_flush(lp, false, 0);
        Some(key)
    }

    pub fn fangs_to_nbt(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        uuid: [i32; 4],
    ) -> Option<sunrise_core::nbt::Tag> {
        let (base, f) = (
            lp.common.lv.store.base(key)?,
            lp.common.lv.bodies.fangs.get(key)?,
        );
        let owner = mod_api::EntityId::new(f.owner)
            .and_then(|owner_id| self.entity_uuid_in_level(lp, owner_id.get()));
        Some(sunrise_sim::entity_nbt::evoker_fangs_to_nbt(
            base.position(),
            base.velocity,
            base.fire_ticks,
            base.yaw,
            f.warmup,
            owner,
            uuid,
            lp.common.lv.store.raw(key),
        ))
    }
    pub(in crate::game::server_side) fn loaded_fangs_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        tag: &sunrise_core::nbt::Tag,
    ) -> u32 {
        match tag.get("Owner") {
            Some(sunrise_core::nbt::Tag::IntArray(v)) => v.as_slice().try_into().ok(),
            _ => None,
        }
        .and_then(|u| self.mob_by_uuid(lp, u))
        .unwrap_or(0)
    }

    /// `Entity.discard` of the fangs `key`: out of the store and its column, scoreboard and tables told.
    fn remove_fangs_key(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let (id, uuid) = (base.id.get(), base.uuid);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:evoker_fangs",
            Some("discarded")
        );
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.fangs.remove(key);
        self.common
            .score
            .board
            .entity_removed(&sunrise_sim::save::uuid_text(uuid));
        self.forget_entity(lp, id);
        self.native_entity_left(lp, id);
    }

    /// `EvokerFangs.tick` for the fangs `key`: `baseTick`'s fire, then the warmup, the bite and the 22 ticks of life.
    pub fn tick_fangs_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        self.burn_down_inert(lp, key);
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        let (id, p) = (base.id.get(), base.position());
        let Some(f) = lp.common.lv.bodies.fangs.get_mut(key) else {
            return Ok(());
        };
        f.warmup = f.warmup.wrapping_sub(1);
        if f.warmup >= 0 {
            return Ok(());
        }
        if f.warmup == -8 {
            self.fangs_bite(lp, key);
        }
        let Some(f) = lp.common.lv.bodies.fangs.get_mut(key) else {
            return Ok(());
        };
        let first = !std::mem::replace(&mut f.started, true);
        f.life -= 1;
        let keep = f.life >= 0;
        if first {
            self.lan_entity_event(lp, id as i32, 4, [p.x, p.y, p.z]);
            if let Some(random) = lp.common.lv.store.random_mut(key) {
                let _pitch = fang_attack_pitch(random);
            }
        }
        if !keep {
            self.remove_fangs_key(lp, key);
        }
        Ok(())
    }
    /// `dealDamageTo` everything alive in the fangs' box (0.5 x 0.8, inflated 0.2 sideways) but the evoker's allies.
    pub(in crate::game::server_side) fn fangs_bite(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let (Some(base), Some(fangs_owner)) = (
            lp.common.lv.store.base(key),
            lp.common.lv.bodies.fangs.get(key).map(|f| f.owner),
        ) else {
            return;
        };
        let (fangs_id, at) = (base.id.get(), base.position());
        let pos = [at.x, at.y, at.z];
        let half = 0.25 + 0.2;
        let lo = Vec3::new(at.x - half, at.y, at.z - half);
        let hi = Vec3::new(at.x + half, at.y + 0.8, at.z + half);
        let area = Aabb::new(lo, hi);
        // `EvokerFangs.dealDamageTo`: indirectMagic(fangs, owner) while the owner lives, plain magic once it is gone.
        let owner = mob_key_of(lp, fangs_owner)
            .and_then(|k| mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, k))
            .is_some_and(|r| r.synced.alive())
            .then_some(fangs_owner);
        let bite = move |g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            if let Some(p) = g.player_view(lp)
                && p.alive
                && p.bounds.intersects(area)
            {
                let kind = match owner {
                    Some(_) => "minecraft:indirect_magic",
                    None => "minecraft:magic",
                };
                g.mob_hits_player_caused(lp, 6.0, pos, kind, owner);
            }
        };
        bite(self, lp);
        self.each_guest_hit(lp, bite);
        // `Entity.isAlliedTo`: the owner's or the target's `considersEntityAsAlly`, teams included.
        let victims: Vec<(EntityKey, u32)> = {
            let store = &lp.common.lv.store;
            let mobs = &lp.common.lv.bodies.mobs;
            let live = move || {
                mobs.iter().filter_map(move |(k, m)| {
                    Some((k, m, store.base(k).filter(|b| !b.is_removed())?))
                })
            };
            let illagers: Vec<u32> = live()
                .filter(|(_, m, _)| is_illager(m.species()))
                .map(|(_, _, b)| b.id.get())
                .collect();
            // A missing owner hurts everyone (`currentOwner == null`).
            let owner_known = illagers.contains(&fangs_owner);
            let at_ref = ServerAtRef { g: self, lp: &*lp };
            let teams = at_ref.teams_view();
            let team_of = |id: u32| teams.of(sunrise_sim::mobs::Who::Mob(id));
            let allies: Vec<u32> = if owner_known {
                live()
                    .filter(|(_, m, b)| {
                        let id = b.id.get();
                        let other = Party {
                            illager: is_illager(m.species()),
                            team: team_of(id),
                        };
                        let root = (m.species() == Species::Vex)
                            .then_some(m.extra.counter2 as u32)
                            .filter(|r| illagers.contains(r))
                            .map(|r| {
                                (
                                    r == fangs_owner,
                                    Party {
                                        illager: true,
                                        team: team_of(r),
                                    },
                                )
                            });
                        let owner = Party {
                            illager: true,
                            team: team_of(fangs_owner),
                        };
                        fangs_allied(owner, other, root)
                    })
                    .map(|(_, _, b)| b.id.get())
                    .collect()
            } else {
                Vec::new()
            };
            // A hurt can run server hooks that change the mobs: keep the victims by identity.
            live()
                .filter(|(_, m, b)| {
                    b.id.get() != fangs_owner
                        && !allies.contains(&b.id.get())
                        && m.bounds(b).intersects(area)
                })
                .map(|(k, _, b)| (k, b.id.get()))
                .collect()
        };
        let attacker = owner.map(sunrise_sim::mobs::Who::Mob);
        for (victim_key, id) in victims {
            let Some(mut base) = lp.common.lv.store.base(victim_key).copied() else {
                continue;
            };
            if base.is_removed()
                || !mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, victim_key)
                    .is_some_and(|r| r.synced.alive())
            {
                continue;
            }
            let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, victim_key) else {
                continue;
            };
            // So `living_knockback` sees who the fangs' owner is and what they hold.
            let attack = self.attack_of_who(lp, attacker);
            let plan = self.prepare_knockback_credit(lp, id as i32, attacker, &attack);
            // The hit's causing entity, lent to its listeners beside the victim.
            let causing = self.causer_id(lp, attacker);
            let decision = crate::game::entity_server::causer_decision!(lp; self, causing);
            let hit_dim = lp.common.lv.dim();
            let mut credit = plan.lend(victim_key, &mut lp.common.lv.bodies.living);
            crate::game::entity_server::victim_and_causer!(lp;
                self, victim_key, causing, decision => victim, lend
            );
            let hurt = victim.damage(
                &mut base,
                &mut synced,
                crate::game::entity_server::damage_level_at!(hit_dim; lp; self, &attack, &mut credit, lend),
                6.0,
                sunrise_sim::mobs::Damage {
                    kind: if owner.is_some() {
                        sunrise_sim::mobs::DamageKind::IndirectMagic
                    } else {
                        sunrise_sim::mobs::DamageKind::Magic
                    },
                    attacker,
                    from: Some(pos),
                    // `indirectMagic(this, owner)`; `magic()` names no entity.
                    direct: owner.is_some().then_some("minecraft:evoker_fangs"),
                    direct_on_fire: false,
                    attacker_species: None,
                },
            );
            self.settle_mob_row(lp, victim_key, Some(&base), Some(&synced));
            let Some((victim_key, hurt)) = self.complete_mob_hurt(lp, victim_key, hurt) else {
                continue;
            };
            self.finish_mob_damage_at(lp, victim_key);
            self.settle_mob_hurt(lp, id);
            if hurt && owner.is_some() {
                self.mob_post_attack(
                    lp,
                    id,
                    attacker,
                    Some((fangs_id, "minecraft:evoker_fangs")),
                    Some("minecraft:indirect_magic"),
                );
            }
        }
    }
}
/// `EntityTypeTags.ILLAGER` members, the types of `ILLAGER_FRIENDS`.
pub(in crate::game::server_side) fn is_illager(s: Species) -> bool {
    // tag: minecraft:illager
    matches!(
        s,
        Species::Evoker | Species::Illusioner | Species::Pillager | Species::Vindicator
    )
}
/// One side of an ally check: whether it is an illager and its team.
#[derive(Clone, Copy)]
pub struct Party<'a> {
    pub illager: bool,
    pub team: Option<&'a sunrise_game_data::scoreboard::Team>,
}
/// `AbstractIllager.considersEntityAsAlly(other)`: the base rule (the teams
/// are allied), or an illager friend while both have no team.
pub(in crate::game::server_side) fn illager_considers(me: Party, other: Party) -> bool {
    sunrise_game_data::scoreboard::teams_allied(me.team, other.team)
        || other.illager && me.team.is_none() && other.team.is_none()
}
/// `owner.isAlliedTo(other)` for an evoker owner: `Evoker.considersEntityAsAlly`
/// either way round. `vex_root` is the root owner of a vex target (whether it
/// is the owner itself, and its party); the owner treats such a vex as an ally
/// when its root owner is.
pub fn fangs_allied(owner: Party, other: Party, vex_root: Option<(bool, Party)>) -> bool {
    illager_considers(owner, other)
        || other.illager && illager_considers(other, owner)
        || !other.illager && sunrise_game_data::scoreboard::teams_allied(other.team, owner.team)
        || vex_root.is_some_and(|(is_owner, root)| is_owner || illager_considers(owner, root))
}
