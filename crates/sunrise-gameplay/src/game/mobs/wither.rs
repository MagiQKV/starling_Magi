//! The wither on the game side: building it (`WitherSkullBlock.checkSpawn`),
//! its boss bar, and its skulls hitting and exploding.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use sunrise_core::{geometry::Direction, position::BlockPos};
use sunrise_gameplay_common::game::dragon_common::SPECIAL;
use sunrise_items::items::ItemStack;
use sunrise_sim::block_pattern::{BlockPattern, PatternMatch, WITHER_FULL};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::{
    mobs::{Damage, DamageKind, Species, Who, mob_read, mob_synced_ref},
    projectiles::Projectile,
};
use sunrise_world::registry::BlockStateId;

impl ServerGame<'_> {
    /// `LivingEntity.createWitherRose`: a mob a wither killed leaves a wither
    /// rose where it stood (with mobGriefing, on air that can hold it), else
    /// drops one.
    pub(in crate::game) fn create_wither_rose(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &sunrise_sim::mobs::Mob,
        tick_count: u32,
        position: [f64; 3],
    ) {
        let wither = match m.ai.last_hurt_by {
            Some(Who::Mob(id))
                if m.ai.last_hurt_by_player <= 0
                    && tick_count as i32 - m.ai.last_hurt_by_time <= 100
                    && self.is_wither(lp, id) =>
            {
                Some(id)
            }
            _ => None,
        };
        self.create_wither_rose_at(lp, position, wither);
    }
    /// `LivingEntity.createWitherRose` for a dying player (`ServerPlayer.die`),
    /// whose kill credit is `killer`.
    pub(in crate::game::server_side) fn create_wither_rose_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        position: [f64; 3],
        killer: Option<u32>,
    ) {
        let wither = killer.filter(|&id| self.is_wither(lp, id));
        self.create_wither_rose_at(lp, position, wither);
    }
    /// `getKillCredit` naming a wither that is still in the level.
    fn is_wither(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
        self.mob_key_by_id(lp, id)
            .and_then(|key| mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key))
            .is_some_and(|r| r.synced.alive() && r.mob.species() == Species::Wither)
    }
    fn create_wither_rose_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        position: [f64; 3],
        wither: Option<u32>,
    ) {
        let Some(wither) = wither else {
            return;
        };
        let pos = [
            position[0].floor() as i32,
            position[1].floor() as i32,
            position[2].floor() as i32,
        ];
        let registry = self.common.pack.assets.registry;
        let rose = registry.default_state("minecraft:wither_rose");
        // NeoForge: `canEntityGrief` for the wither.
        if self.can_entity_grief(lp, Some(wither))
            && let Some(rose) = rose
            && self
                .common
                .res
                .facts()
                .is_air(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
            && self.with_level(lp, |b, level, ticks| {
                b.can_survive(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]), rose)
            })
        {
            let _ = self.level_set(lp, pos, rose);
            return;
        }
        self.spawn_item_own(lp, ItemStack::new("minecraft:wither_rose", 1), position, 0);
    }
    fn is_wither_skull_state(&self, state: BlockStateId) -> bool {
        matches!(
            &*self.res.facts().get(state).name,
            "minecraft:wither_skeleton_skull" | "minecraft:wither_skeleton_wall_skull"
        )
    }

    /// `pattern.find(level, pos)` for the wither patterns: '^' a wither
    /// skeleton skull, '#' a summon base block, '~' air. `at_origin` can
    /// substitute a proposed state without putting it in the world.
    pub(in crate::game::server_side) fn find_wither_pattern(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pattern: BlockPattern,
        pos: [i32; 3],
        at_origin: BlockStateId,
    ) -> Option<PatternMatch> {
        pattern.find(pos, |key, p| {
            let state = if p == pos {
                at_origin
            } else {
                lp.common.lv.world.block(p[0], p[1], p[2])
            };
            match key {
                '^' => self.is_wither_skull_state(state),
                '#' => self
                    .common
                    .res
                    .items()
                    .block_tags
                    .get("minecraft:wither_summon_base_blocks")
                    .is_some_and(|tag| tag.contains(&*self.common.res.facts().get(state).name)),
                _ => self.common.res.facts().is_air(state),
            }
        })
    }

    /// The same spawn eligibility for an actual or proposed skull placement.
    pub(in crate::game) fn wither_spawn_pattern(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        placed: [i32; 3],
        state: BlockStateId,
    ) -> Option<(PatternMatch, Vec<[i32; 3]>)> {
        if self.common.ui.difficulty == 0 || !self.is_wither_skull_state(state) {
            return None;
        }
        let found = self.find_wither_pattern(lp, WITHER_FULL, placed, state)?;
        let cells = found.front_cells();
        if cells
            .iter()
            .any(|pos| lp.common.lv.world.carrier_fences.locks_cell(pos))
        {
            return None;
        }
        Some((found, cells))
    }

    /// `WitherSkullBlock.checkSpawn`: the T of three skulls on four soul sand
    /// or soul soil, built in any orientation, becomes a wither.
    pub(in crate::game) fn check_wither_spawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        placed: [i32; 3],
    ) -> sunrise_game_data::Result<()> {
        // A chosen placement captures the pattern clears in its savepoint. Other
        // transactional routes still do not stage the wither callback.
        let staged = self.captures_placement(LevelKey::of(&lp.common.lv));
        if !self.common.transactions.frames.is_empty() && !staged {
            return Ok(());
        }
        let state = lp.common.lv.world.block(placed[0], placed[1], placed[2]);
        let Some((found, cells)) = self.wither_spawn_pattern(lp, placed, state) else {
            return Ok(());
        };
        if staged {
            self.clear_pattern_blocks(lp, &cells)?;
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::WitherPattern(found, cells),
            );
            return Ok(());
        }
        // Clear and update the formation before the item notice, without publishing
        // unrelated effects that were already queued (notably the item's place sound
        // and block_place event). Restore those even if pattern processing fails.
        let pending = std::mem::take(&mut lp.common.lv.level_events);
        let result = self
            .clear_pattern_blocks(lp, &cells)
            .and_then(|()| self.finish_wither_pattern(lp, found, &cells));
        lp.common.lv.level_events.splice(..0, pending);
        result
    }

    pub(in crate::game) fn finish_wither_pattern(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        found: PatternMatch,
        cells: &[[i32; 3]],
    ) -> sunrise_game_data::Result<()> {
        // The cells were cleared before spawning. The wither appears on the middle of
        // the bottom row facing along the pattern's forwards axis, then neighbours update.
        let base = found.block(1, 2, 0);
        let at = [
            f64::from(base[0]) + 0.5,
            f64::from(base[1]) + 0.55,
            f64::from(base[2]) + 0.5,
        ];
        let yaw = if matches!(found.forwards, Direction::West | Direction::East) {
            0.0
        } else {
            90.0
        };
        let id = self.create_triggered(lp, "minecraft:wither", at, yaw);
        if let Some(key) = id.and_then(|id| self.mob_key_by_id(lp, id)) {
            self.with_mob_turn(lp, key, |t| {
                t.mob.persistent = true;
                sunrise_sim::mobs::wither::make_invulnerable(t.mob, t.synced);
            });
            self.lan_add_joined(lp, key);
        }
        // SUMMONED_ENTITY for each player within 50 blocks of the wither's box.
        self.trigger_summoned(lp, id, 50.0);
        self.update_pattern_blocks(lp, cells)
    }
    /// `WitherSkull.onHitEntity` / `onHit`: 8 `wither_skull` damage from a
    /// skull with an owner (healing a wither owner 5 when it kills), else 5
    /// `magic`, withering on a living target that took it (10 seconds on
    /// Normal, 40 on Hard, none on Easy), then a power 1 blast.
    pub fn wither_skull_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: sunrise_sim::projectiles::Hit,
        at: [f64; 3],
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return Ok(());
        };
        let (shot, pos) = (base.id.get(), base.position());
        let who = match hit {
            sunrise_sim::projectiles::Hit::Entity { who, .. } => Some(who),
            _ => None,
        };
        // Projectile.getOwner: none once the owner is gone.
        let live_owner = self.resolved_projectile_owner(lp, p.owner, p.guest);
        let owner = match live_owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        // A live player owner is the lent attack's attacker; no owner at all
        // names no causing entity (`magic()`), even though the skull's attack
        // still carries the dead shooter.
        let cause = match live_owner {
            Some(Who::Mob(id)) => sunrise_gameplay_common::game::creatures::KnownCause::Entity(id),
            Some(Who::Player) => sunrise_gameplay_common::game::creatures::KnownCause::Attack,
            None => sunrise_gameplay_common::game::creatures::KnownCause::None,
        };
        let from = [p.previous.x, p.previous.y, p.previous.z];
        let skull = skull_source(live_owner, from);
        let (amount, kind) = (skull.amount, skull.kind);
        let wither_ticks = match self.difficulty_id(lp) {
            2 => 200,
            3 => 800,
            _ => 0,
        };
        match who {
            Some(Who::Player) => {
                // WitherSkull.onHitEntity's source: the wither launched
                // it, and `magic` names no entity and no position.
                lp.pl.combat.0.projectile_owner = owner;
                if skull.from.is_none() {
                    lp.pl.combat.0.projectile_direct = None;
                }
                let damage_type =
                    sunrise_gameplay_common::game::creatures::damage_type(kind, false);
                let hit = self.hurt_player_from(lp, amount, skull.from, damage_type, cause, false);
                // A totem that fired saves the player inside hurtServer:
                // still alive, so run the enchantments instead of healing the owner.
                let killed = lp.common.pl.player.as_ref().is_some_and(|pl| {
                    killed(
                        hit,
                        pl.health.dead_or_dying(),
                        pl.health.has_pending_protection(),
                    )
                });
                if killed {
                    self.heal_skull_owner(lp, p, live_owner);
                } else if hit && live_owner.is_some() {
                    self.shot_post_attack(lp, shot, p, Who::Player, damage_type);
                }
                if hit && wither_ticks > 0 {
                    self.give_player_effect(lp, "minecraft:wither", wither_ticks, 1);
                }
            }
            // EnderDragonPart.hurtServer / EndCrystal.hurtServer: skull with live owner uses wither_skull, else magic.
            Some(Who::Mob(id)) if self.is_special_target(lp, id) => {
                let damage_type = if live_owner.is_some() {
                    "minecraft:wither_skull"
                } else {
                    "minecraft:magic"
                };
                let hit = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                    game.hit_special_full(
                        lp,
                        id,
                        amount,
                        live_owner,
                        p.guest,
                        kind,
                        Some(damage_type),
                        Some(super::dragon::DirectHit::from_projectile(shot, pos, p)),
                    );
                };
                if id >= SPECIAL
                    && mod_api::__private::enabled_listened(mod_api::HookId::LivingDeath)
                    && lp.pl.combat.0.attack().projectile != Some(shot as i32)
                {
                    let attack = self.projectile_attack(lp, shot, p);
                    self.with_attack(lp, attack, hit);
                } else {
                    hit(self, lp);
                }
            }
            Some(Who::Mob(id)) => {
                let owner_species = owner
                    .and_then(|o| self.mob_object(lp, o))
                    .map(|m| sunrise_sim::mobs::species::vanilla_id(m.species()));
                let source = Damage {
                    kind,
                    attacker: live_owner,
                    from: skull.from,
                    // `magic()` for an ownerless skull names no entity.
                    direct: live_owner.is_some().then(|| p.entity_type()),
                    direct_on_fire: false,
                    attacker_species: owner_species,
                };
                let mut survived_hit = false;
                let victim_row = self.mob_key_by_id(lp, id).and_then(|victim_key| {
                    let base = lp.common.lv.store.base(victim_key).copied()?;
                    Some((victim_key, base))
                });
                let killed = match victim_row {
                    Some((victim_key, mut victim_base)) => {
                        let plan = self.prepare_knockback_credit(
                            lp,
                            id as i32,
                            source.attacker,
                            lp.pl.combat.0.attack(),
                        );
                        // The hit's causing entity, lent to its listeners beside the victim.
                        let causing = self.causer_id(lp, source.attacker);
                        let decision =
                            crate::game::entity_server::causer_decision!(lp; self, causing);
                        let hit_dim = lp.common.lv.dim();
                        let mut credit = plan.lend(victim_key, &mut lp.common.lv.bodies.living);
                        let Some(mut victim_synced) =
                            lend_mob_synced(&lp.common.lv.store, victim_key)
                        else {
                            return Ok(());
                        };
                        crate::game::entity_server::victim_and_causer!(lp;
                            self, victim_key, causing, decision => victim, lend
                        );
                        let hit = victim.damage(
                            &mut victim_base,
                            &mut victim_synced,
                            crate::game::entity_server::damage_level_at!(hit_dim; lp;
                                self,
                                lp.pl.combat.0.attack(),
                                &mut credit,
                                lend
                            ),
                            amount,
                            source,
                        );
                        self.settle_mob_row(
                            lp,
                            victim_key,
                            Some(&victim_base),
                            Some(&victim_synced),
                        );
                        let Some((victim_key, hit)) = self.complete_mob_hurt(lp, victim_key, hit)
                        else {
                            return Ok(());
                        };
                        self.finish_mob_damage_at(lp, victim_key);
                        let alive = mob_synced_ref(&lp.common.lv.store, victim_key)
                            .is_some_and(|synced| synced.alive());
                        survived_hit = hit && alive;
                        hit && !alive
                    }
                    None => {
                        let mut skull_p = p.clone();
                        skull_p.owner = live_owner;
                        let damage_type = self.projectile_damage_type(lp, &skull_p);
                        let info = sunrise_gameplay_common::game::creatures::ProjectileHitInfo::from_projectile(
                            &base,
                            &skull_p,
                            damage_type,
                            amount,
                            None,
                        );
                        let _ = self.projectile_hurts_non_mob(lp, &info, id);
                        false
                    }
                };
                self.settle_mob_hurt(lp, id);
                if survived_hit && live_owner.is_some() {
                    self.mob_post_attack(
                        lp,
                        id,
                        live_owner,
                        Some((shot, "minecraft:wither_skull")),
                        Some("minecraft:wither_skull"),
                    );
                }
                if survived_hit && wither_ticks > 0 {
                    let effect_source = match live_owner {
                        Some(Who::Mob(owner_id)) => self.entity(lp, owner_id),
                        Some(Who::Player) => self.entity(lp, self.own_entity_id(lp) as u32),
                        None => None,
                    }
                    .or_else(|| self.entity(lp, shot));
                    self.add_mob_effect(
                        lp,
                        id,
                        sunrise_level::effects::EffectInstance::new("wither", wither_ticks, 1),
                        effect_source,
                    );
                }
                if killed {
                    self.heal_skull_owner(lp, p, live_owner);
                }
            }
            None => {}
        }
        // Projectile.onHit emits PROJECTILE_LAND after onHitEntity and before WitherSkull.onHit explodes.
        self.projectile_hit_landed_event(lp, shot, p.owner, hit);
        lp.pl.combat.0.explosion_owner = owner;
        lp.pl.combat.0.explosion_in_water = p.touching_water;
        // The blast's source names a player owner, for the dragon's kill credit.
        self.set_blast_by_player(lp, live_owner == Some(Who::Player));
        // WitherSkull.getBlockExplosionResistance: only a blue skull's blast
        // caps a destroyable block's resistance at 0.8 (`isDangerous`).
        if matches!(
            p.kind,
            sunrise_sim::projectiles::ProjectileKind::WitherSkull { dangerous: true }
        ) {
            lp.pl.combat.0.blast_resistance_cap = Some(0.8);
        }
        lp.pl.combat.0.explosion_direct = Some((shot, p.entity_type()));
        let result = self.with_impacting_projectile(lp, key, p, |g, lp| {
            g.with_hive_emptying_blast(lp, |g, lp| {
                let silent = g.entity_silent(lp, shot);
                g.explode(
                    lp,
                    Some(shot),
                    at,
                    1.0,
                    super::explosion::ExplosionSource::default()
                        .with_silence(silent)
                        .with_entity(
                            shot,
                            "minecraft:wither_skull",
                            sunrise_sim::health::DirectEntity::Projectile,
                        ),
                )
            })
        });
        lp.pl.combat.0.explosion_direct = None;
        lp.pl.combat.0.blast_resistance_cap = None;
        self.set_blast_by_player(lp, false);
        lp.pl.combat.0.explosion_owner = None;
        lp.pl.combat.0.explosion_in_water = false;
        result
    }
    /// Runs `blast` with the impacting projectile `p` back among the level's
    /// projectiles, as vanilla's skull is still in the level while it
    /// explodes: the tick removed its row before the hit, so a part asked
    /// during the blast (`can_entity_destroy` with the skull) could not read
    /// it. The body returns under its own key and leaves again afterwards.
    fn with_impacting_projectile<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        blast: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        let lent = !lp.common.lv.bodies.projectiles.contains(key);
        if lent {
            lp.common.lv.bodies.projectiles.insert(key, p.clone());
        }
        let result = blast(self, lp);
        if lent {
            lp.common.lv.bodies.projectiles.remove(key);
        }
        result
    }
    /// `livingOwner.heal(5.0F)` after the skull killed: `LivingEntity.heal`
    /// does nothing to an owner at no health.
    fn heal_skull_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &Projectile,
        owner: Option<Who>,
    ) {
        match owner {
            Some(Who::Mob(id)) => {
                let key = self.mob_key_by_id(lp, id);
                if let Some(key) = key
                    && let Some(mut synced) =
                        lend_mob_synced(&lp.common.lv.store, key).filter(|s| s.alive())
                    && let Some(w) = lp.common.lv.bodies.mobs.get_mut(key)
                    && let Some(base) = lp.common.lv.store.base(key)
                {
                    w.heal(
                        base,
                        &mut synced,
                        &self.common.loop_context,
                        &|| crate::game::entity_server::hit_reads_of!(lp; self),
                        5.0,
                    );
                    self.write_back_mob(lp, key, Some(&synced));
                }
            }
            // The player (or the guest acting now) who owns the skull.
            Some(Who::Player)
                if p.guest.is_none() || p.guest == self.server.players.actor_conn() =>
            {
                self.apply_effect_action(lp, sunrise_level::effects::EffectAction::Heal(5.0));
            }
            _ => {}
        }
    }
}
/// `!target.isAlive()` after a hit that landed: a totem that fired keeps the
/// player alive.
pub(in crate::game::server_side) fn killed(
    hurt: bool,
    dead_or_dying: bool,
    totem_used: bool,
) -> bool {
    hurt && dead_or_dying && !totem_used
}
/// `WitherSkull.onHitEntity`'s damage source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) struct SkullSource {
    pub(in crate::game) amount: f32,
    pub(in crate::game) kind: DamageKind,
    /// The source's position: the skull's for `witherSkull(skull, owner)`,
    /// none for `magic()`, which has no entity.
    pub(in crate::game) from: Option<[f64; 3]>,
}
/// 8 `wither_skull` from a skull with a living owner, else 5 `magic`.
/// `skull` is where the skull is.
pub(in crate::game::server_side) fn skull_source(
    owner: Option<Who>,
    skull: [f64; 3],
) -> SkullSource {
    match owner {
        Some(_) => SkullSource {
            amount: 8.0,
            kind: DamageKind::WitherSkull,
            from: Some(skull),
        },
        None => SkullSource {
            amount: 5.0,
            kind: DamageKind::Magic,
            from: None,
        },
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_gameplay_common::game::transactions::{LevelKey, TransactionsGameExt as _};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unowned_skull_hurts_as_magic_from_nowhere() {
        // DamageSources.magic(): no entity and no position, so nothing to
        // blame or push away from.
        let at = [1.0, 64.0, 2.0];
        let unowned = skull_source(None, at);
        assert_eq!((unowned.amount, unowned.kind), (5.0, DamageKind::Magic));
        assert_eq!(unowned.from, None);
        // witherSkull(skull, owner): from where the skull is.
        let owned = skull_source(Some(Who::Mob(3)), at);
        assert_eq!((owned.amount, owned.kind), (8.0, DamageKind::WitherSkull));
        assert_eq!(owned.from, Some(at));
        assert_eq!(skull_source(Some(Who::Player), at), owned);
    }

    #[test]
    fn a_totem_that_fires_is_no_kill() {
        assert!(killed(true, true, false));
        // The totem restores health next tick: alive inside hurtServer.
        assert!(!killed(true, true, true));
        assert!(!killed(true, false, false));
        assert!(!killed(false, true, false));
    }
}
