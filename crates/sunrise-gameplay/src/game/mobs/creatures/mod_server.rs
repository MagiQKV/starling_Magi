#[cfg(test)]
use crate::game::ServerGame;

pub(in crate::game) struct LandedPlayerArrow {
    victim: u32,
    shot: u32,
    attack: Attack,
    arrow: Projectile,
}
use super::piston_push::Lid;
#[allow(unused_imports)]
use super::{Dim, InteractTarget, view_vector};
use crate::game::server_side::entity_server::ProjectileMotion;
use crate::game::server_side::lan_entities::commit_next_entity_id;
use crate::game::server_side::natural_spawning::NewMob;
use borrowed_tick::{lend_mob_synced, mob_read, mob_synced_ref};
use mod_api::{EquipmentSlot, LootDrops, SoundSource};
use std::{borrow::Cow, sync::Arc};
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEngine};
use sunrise_gameplay_common::game::combat_common::PlayerCredit;
use sunrise_gameplay_common::game::creatures::DyingDrops;
use sunrise_gameplay_common::game::creatures::NormalMobActions;
use sunrise_gameplay_common::game::creatures::OrbOrder;
use sunrise_gameplay_common::game::creatures::ProjectileHitter;
use sunrise_gameplay_common::game::creatures::SpawnReason;
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_gameplay_common::game::creatures::arrow_miss;
use sunrise_gameplay_common::game::creatures::breeding_credit;
use sunrise_gameplay_common::game::creatures::bucketable;
use sunrise_gameplay_common::game::creatures::death_source::death_hurt_source;
use sunrise_gameplay_common::game::creatures::dye_mix;
use sunrise_gameplay_common::game::creatures::killed_by_mob;
use sunrise_gameplay_common::game::creatures::mob_effect_instance;
use sunrise_gameplay_common::game::creatures::projectile_targets::{
    NonMobHit, ProjectileHitInfo, TargetQuery,
};
use sunrise_gameplay_common::game::creatures::seen;
use sunrise_gameplay_common::game::creatures::*;
use sunrise_gameplay_common::game::dragon_common::SPECIAL;
use sunrise_gameplay_common::game::item_abilities::ability;
use sunrise_gameplay_common::game::level_sounds_common::LevelSound;
use sunrise_gameplay_common::projectile_world::ProjWorld;
use sunrise_sim::health::source_damage_type;
use sunrise_sim::mobs::{MobRead, MobSyncedRef, MobSyncedWork};
use sunrise_sim::store::{
    base::{BaseFlags, EntityBase},
    entity_store::{RuntimeBits, SyncBits},
    key::EntityKey,
    occupant::ServerOccupant,
};
use {
    sunrise_game_data::Result, sunrise_items::items::ItemStack,
    sunrise_level::particle_options::ParticleType, sunrise_sim::entities::arrows::EntityHit,
    sunrise_sim::health::Attack, sunrise_sim::health::HealthEvent, sunrise_sim::health::HurtSource,
    sunrise_sim::mobs::Damage, sunrise_sim::mobs::DamageKind, sunrise_sim::mobs::Mob,
    sunrise_sim::mobs::MobEvent, sunrise_sim::mobs::MobWorld, sunrise_sim::mobs::PlayerView,
    sunrise_sim::mobs::Seen, sunrise_sim::mobs::Species, sunrise_sim::mobs::Who,
    sunrise_sim::mobs::ai::eating_sound_is_bound,
    sunrise_sim::mobs::ai::eating_sound_with_variants,
    sunrise_sim::mobs::ai::feed_animal_with_variants, sunrise_sim::mobs::ai::takes_food,
    sunrise_sim::mobs::entity_sounds::full_id, sunrise_sim::mobs::finalize::Group,
    sunrise_sim::mobs::spawning, sunrise_sim::projectiles::Hit,
    sunrise_sim::projectiles::Projectile, sunrise_sim::projectiles::ProjectileKind,
};

/// A mob a create-type helper put in the store but not yet added (`addFreshEntity`): its wire id, and its tree's keys for `lan_add_joined_batch` at the flow's add point.
#[must_use]
pub(in crate::game) struct JoinedMob {
    pub id: u32,
    pub keys: Vec<EntityKey>,
}

struct ProjectileFlight {
    id: u32,
    pos: Vec3,
    vel: Vec3,
    random: sunrise_core::random::EntityRandom,
}

enum PendingNormal<'a> {
    Actions(&'a mut NormalMobActions),
    Log(&'a mut MobOutputLog),
}

/// A mob being worn down: its wire id, store key (which tells it from a later holder of the id) and where it stood.
#[derive(Clone, Copy)]
struct Wearer {
    id: u32,
    key: EntityKey,
    at: [f64; 3],
}

impl PendingNormal<'_> {
    fn pop_step(&mut self) -> Option<(MobEvent, Option<u32>)> {
        match self {
            Self::Actions(actions) => actions.pop_step(),
            Self::Log(log) => log.pop_normal_step(),
        }
    }

    fn actions_mut(&mut self) -> &mut NormalMobActions {
        match self {
            Self::Actions(actions) => actions,
            Self::Log(log) => &mut log.actions,
        }
    }
}

#[path = "borrowed_tick_server.rs"]
pub(in crate::game) mod borrowed_tick;

#[path = "seen_cache_server.rs"]
pub(in crate::game) mod seen_cache;

#[path = "breeding_server.rs"]
pub(in crate::game) mod breeding;

#[path = "player_loot_entity_server.rs"]
pub(in crate::game) mod player_loot_entity;

#[path = "projectile_targets_server.rs"]
pub(in crate::game) mod projectile_targets;

#[path = "pufferfish_player_server.rs"]
pub(in crate::game) mod pufferfish_player;

#[path = "world_view_server.rs"]
pub(in crate::game) mod world_view;

#[path = "death_weapon_server.rs"]
pub(in crate::game) mod death_weapon;

#[path = "knockback_server.rs"]
pub(in crate::game) mod knockback;

pub(in crate::game) mod combat_adaptations;
pub(in crate::game) mod conversion_identity;
pub(in crate::game) mod death_tail;
pub(in crate::game) mod destroy_rules;
pub(in crate::game) mod hoglin_target;
#[path = "../../creatures/mob_conversion.rs"]
pub(in crate::game) mod mob_conversion;
pub(in crate::game) mod residency;
pub(in crate::game) mod section_steps;

#[cfg(any(test, feature = "test-support"))]
pub mod peaceful_fixture;

#[cfg(test)]
#[test]
#[ignore = "daily"]
fn a_hand_egg_checks_and_spawns_the_type_named_by_its_component() {
    use sunrise_core::nbt::Tag;
    use sunrise_level::chunk::block_entity::BlockEntity;
    use sunrise_sim::mobs::spawner::{SpawnDataExt, SpawnerExt};
    use {
        sunrise_gameplay_common::game::execution_role::ExecutionRole,
        sunrise_gameplay_common::game::server_side::commands::peaceful_tests,
    };
    peaceful_fixture::with_types(ExecutionRole::IntegratedServer, |game| {
        game.with_turn(|game, lp| {
            game.set_mode_id(lp, 0);
            game.server.forced_hit = Some(sunrise_gameplay_common::game::Hit {
                pos: [4, 64, 4],
                face: [0, 1, 0],
                point: [4.5, 65.0, 4.5],
                inside: false,
            });
            let egg = peaceful_tests::trader_egg();
            lp.common.pl.inventory[lp.common.pl.selected] = Some(egg.clone());
            assert!(game.use_spawn_egg(lp, &egg).unwrap());
            assert!(game.server.use_failed);
            assert!(lp.common.lv.bodies.mobs.is_empty());
            assert_eq!(game.held(&lp.common).unwrap().count, 1);

            game.server.use_failed = false;
            game.set_difficulty_forced(lp, 2);
            assert!(game.use_spawn_egg(lp, &egg).unwrap());
            assert!(!game.server.use_failed);
            assert!(game.held(&lp.common).is_none());
            assert_eq!(lp.common.lv.bodies.mobs.len(), 1);
            assert_eq!(
                lp.common.lv.bodies.mobs.iter().next().unwrap().1.kind.id,
                peaceful_tests::TRADER
            );

            let mut egg = egg;
            egg.data_mut().set_other(
                "minecraft:entity_data",
                Some(Tag::compound([
                    ("id", Tag::String(peaceful_tests::TRADER.into())),
                    ("NoAI", Tag::Byte(1)),
                ])),
            );
            let key = (4, 64, 4);
            for op in [false, true] {
                lp.pl.permission = if op { 2 } else { 0 };
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(key, BlockEntity::Spawner(Box::default()));
                lp.common.pl.inventory[lp.common.pl.selected] = Some(egg.clone());
                assert!(game.use_spawn_egg(lp, &egg).unwrap());
                assert!(game.held(&lp.common).is_none());
                let BlockEntity::Spawner(spawner) = &lp.common.lv.world.block_entities[&key] else {
                    unreachable!()
                };
                let data = spawner.next_data().unwrap();
                assert_eq!(data.id().as_deref(), Some(peaceful_tests::TRADER));
                assert_eq!(data.entity.get_str("NoAI"), op.then_some(&Tag::Byte(1)));
            }
        })
    });
}

impl crate::game::ServerGame<'_> {
    /// Adds a projectile at `previous` moving at `velocity` with a counter id and the UUID in `own`.
    pub fn add_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut p: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
    ) -> Option<(EntityKey, u32)> {
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let uuid = own.uuid;
        // Projectile.setOwner: the owner's UUID, which its save keeps once the owner is gone.
        if p.owner_ref.is_none() {
            let owner = match p.owner {
                Some(Who::Player) => Some(self.acting_player_uuid(lp)),
                Some(Who::Mob(owner)) => self.entity_uuid_in_level(lp, owner),
                None => None,
            };
            p.owner_ref = owner.map(|uuid| {
                sunrise_sim::store::owner::EntityOwner::new(sunrise_sim::store::base::uuid_to_u128(
                    uuid,
                ))
            });
        }
        let position = p.previous;
        if let Some(a) = p.arrow.as_mut()
            && !p.stuck
        {
            a.spawn_pos = Some(position);
            a.spawn_velocity = Some(velocity);
            a.spawn_rot = Some((p.pitch, p.yaw));
        }
        let kind = p.type_key();
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id)?,
            kind,
            uuid,
            position,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        base.yaw = p.yaw;
        base.pitch = p.pitch;
        base.flags.set(BaseFlags::ON_GROUND, p.ground.on_ground);
        if let Some(arrow) = p.arrow.as_ref() {
            base.flags.set(BaseFlags::NO_PHYSICS, arrow.no_physics);
        }
        let bounds = p.bounds_at(position);
        let key = super::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            sunrise_sim::store::cold::ColdBase::with_random(own.random),
            bounds,
            sunrise_sim::store::entity_store::FamilyBody::for_entity(
                kind,
                false,
                sunrise_sim::projectiles::thrown_type(p.entity_type()).is_some(),
            ),
            &[],
            true,
            move |bodies, key| {
                bodies.projectiles.insert(key, p);
            },
        )?;
        self.sync_family_slots(lp, key);
        Some((key, id))
    }
    /// `Level.addFreshEntity` for a projectile: [`Self::add_projectile`], then its join is told.
    pub fn add_fresh_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut projectile: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
    ) -> Option<u32> {
        if projectile.owner == Some(Who::Player) && projectile.guest.is_none() {
            projectile.guest = self.server.players.actor_conn();
        }
        let (key, id) = self.add_projectile(lp, projectile, velocity, own)?;
        if !self.announce_fresh_join(lp, key, id) {
            return None;
        }
        self.lan_add_joined(lp, key);
        Some(id)
    }

    /// The store key of the mob with wire id `id`, removed or not.
    pub(in crate::game) fn mob_key_by_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        super::native_mob_refs::mob_key(lp, id)
    }

    /// The mob body with wire id `id`, removed or not.
    pub fn mob_object<'l>(
        &self,
        lp: &'l crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'l Mob> {
        super::native_mob_refs::mob_body(lp, id)
    }

    /// The store key of the projectile with wire id `id`, removed or not.
    pub(in crate::game) fn projectile_key_by_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()?;
        lp.common.lv.bodies.projectiles.contains(key).then_some(key)
    }

    /// Writes a working `EntityBase` copy back via `edit_server` (position, motion, rotation, flags, timers).
    pub fn commit_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        base: &EntityBase,
    ) {
        borrowed_tick::write_turn_base(&mut self.edit_server(lp), key, base);
    }

    /// Sets `key`'s velocity to what `edit` makes of its current one.
    pub(in crate::game) fn edit_mob_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        edit: impl FnOnce(Vec3) -> Vec3,
    ) {
        let Some(velocity) = lp.common.lv.store.base(key).map(|b| b.velocity) else {
            return;
        };
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(edit(velocity));
        }
    }

    /// The mob with wire id `id` and its base, removed or not.
    pub(in crate::game) fn mob_and_base<'l>(
        &self,
        lp: &'l crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<(EntityKey, &'l Mob, &'l EntityBase)> {
        let key = self.mob_key_by_id(lp, id)?;
        let lv = &lp.common.lv;
        Some((key, lv.bodies.mobs.get(key)?, lv.store.base(key)?))
    }

    fn selected_mob_player_conn(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<u32> {
        let inc = lp.common.lv.bodies.living(key)?.selected?;
        let host = self.server.lan.as_ref()?;
        host.hub
            .guests
            .iter()
            .find(|g| g.incarnation() == inc)
            .map(|g| g.conn)
    }

    fn set_mob_selected_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        conn: u32,
    ) {
        let Some(inc) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.conn_incarnation(conn))
        else {
            return;
        };
        if lp
            .common
            .lv
            .bodies
            .living(key)
            .is_some_and(|c| c.selected == Some(inc))
        {
            return;
        }
        self.edit_living(lp, key, |c| c.selected = Some(inc));
    }

    /// Ignites `target` for `seconds`; a creative player is not set on fire.
    fn ignite(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Who,
        seconds: i32,
    ) -> Result<()> {
        match target {
            Who::Player => self.common.ignite_player(&mut lp.common, seconds),
            Who::Mob(id) => {
                if let Some(key) = self.mob_key_by_id(lp, id) {
                    self.with_mob_turn(lp, key, |t| {
                        t.mob.ignite_for_ticks(t.base, t.synced, seconds * 20)
                    });
                }
                Ok(())
            }
        }
    }

    /// The mob with wire id `id` beside its base and stored synced slots, removed or not.
    pub(in crate::game) fn mob_read_by_id<'l>(
        &self,
        lp: &'l crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<MobRead<'l>> {
        let key = self.mob_key_by_id(lp, id)?;
        mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
    }

    /// Admits a server-built mob with its kind's default synced slots; see [`Self::admit_new_mob_with_synced`].
    pub fn admit_new_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        cold: sunrise_sim::store::cold::ColdBase,
        mob: Mob,
    ) -> EntityKey {
        let synced = MobSyncedWork::for_mob(&mob, Some(world_variants!(self)));
        self.admit_new_mob_with_synced(lp, base, cold, mob, &synced)
    }

    /// Admits a server-built mob with `synced` installed into store, directory, mob column, and flushes staged mod parts.
    pub fn admit_new_mob_with_synced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut base: EntityBase,
        mut cold: sunrise_sim::store::cold::ColdBase,
        mut mob: Mob,
        synced: &MobSyncedWork,
    ) -> EntityKey {
        mob.init_positioned(&base);
        let bounds = mob.bounds_at(base.position());
        let kind = base.kind;
        let id = base.id.get();
        let mut body = sunrise_sim::store::entity_store::FamilyBody::for_entity(kind, true, false);
        synced.install(&mob, &mut base, &mut cold, &mut body);
        let key = super::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            move |bodies, key| {
                bodies.mobs.insert(key, mob);
            },
        )
        .expect("a new mob's id and UUID are free in its pinned level");
        self.flush_resident_mob_parts(lp, id);
        self.sync_and_drain_mob(lp, key);
        key
    }

    /// Dispatch one arrow entity hit onto LAN guest `victim_conn` without aliasing `Who::Player`.
    pub(in crate::game::server_side) fn arrow_hit_guest_victim(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        arrow_key: EntityKey,
        arrow: &mut Projectile,
        victim_conn: u32,
        amount: f32,
    ) -> Result<EntityHit> {
        let refused = arrow.owner == Some(Who::Player)
            && !self.can_arrow_harm_player(
                lp,
                Who::Player,
                arrow.guest,
                Who::Mob(
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|h| h.hub.guest(victim_conn))
                        .map_or(0, |g| g.entity_id as u32),
                ),
            );
        let shooter = if arrow.owner == Some(Who::Player) {
            self.player_attacker(arrow.guest)
        } else {
            None
        };
        let effect_attacker = shooter
            .as_ref()
            .map_or(self.own_entity_id(lp) as u32, |s| s.0);
        let result = self.guest_hit_by(lp, victim_conn, |g, lp| {
            lp.pl.combat.0.refuse_player_hit = refused;
            lp.pl.combat.0.projectile_attacker = shooter;
            let saved_effect_attacker = lp
                .pl
                .combat
                .0
                .enchantment_projectile_attacker
                .replace(effect_attacker as i32);
            let res = g.arrow_hit_one_entity(lp, arrow_key, arrow, Who::Player, amount, None);
            lp.pl.combat.0.refuse_player_hit = false;
            lp.pl.combat.0.projectile_attacker = None;
            lp.pl.combat.0.enchantment_projectile_attacker = saved_effect_attacker;
            res
        });
        result.unwrap_or(Ok(EntityHit::Refused))
    }
    /// Dispatch one arrow entity hit onto the host player with guest-shooter attribution.
    pub(in crate::game::server_side) fn arrow_hit_host_victim(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        arrow_key: EntityKey,
        arrow: &mut Projectile,
        amount: f32,
        deferred: Option<&mut Option<LandedPlayerArrow>>,
    ) -> Result<EntityHit> {
        let shooter = arrow
            .guest
            .filter(|_| arrow.owner == Some(Who::Player))
            .and_then(|c| self.player_attacker(Some(c)));
        let effect_attacker = shooter
            .as_ref()
            .map(|s| s.0)
            .or_else(|| (arrow.owner == Some(Who::Player)).then(|| self.own_entity_id(lp) as u32));
        let prev_attacker = lp.pl.combat.0.projectile_attacker.take();
        let prev_effect = lp.pl.combat.0.enchantment_projectile_attacker.take();
        lp.pl.combat.0.projectile_attacker = shooter;
        lp.pl.combat.0.enchantment_projectile_attacker = effect_attacker.map(|id| id as i32);
        let outcome =
            self.arrow_hit_one_entity(lp, arrow_key, arrow, Who::Player, amount, deferred);
        lp.pl.combat.0.projectile_attacker = prev_attacker;
        lp.pl.combat.0.enchantment_projectile_attacker = prev_effect;
        outcome
    }
    /// Apply one arrow entity hit (`AbstractArrow.onHitEntity`), returning the hit outcome.
    pub(in crate::game::server_side) fn arrow_hit_one_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        arrow_key: EntityKey,
        arrow: &mut Projectile,
        who: Who,
        amount: f32,
        deferred: Option<&mut Option<LandedPlayerArrow>>,
    ) -> Result<EntityHit> {
        let shot_base = *lp
            .common
            .lv
            .store
            .base(arrow_key)
            .ok_or("an arrow hitting an entity has a live base")?;
        let shot = shot_base.id.get();
        lp.pl.combat.0.projectile_owner = match arrow.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        lp.pl.combat.0.projectile_direct = match who {
            Who::Player => Some(self.target_name(lp, super::commands::Target::Projectile(shot))),
            Who::Mob(_) => None,
        };
        if let Who::Mob(id) = who
            && self.is_special_target(lp, id)
        {
            return Ok(self.special_arrow_hit(lp, arrow_key, arrow, id, amount));
        }
        if let Who::Mob(id) = who {
            let was_stand = super::commands::entity_key_of(&lp.common.lv.store, id)
                .is_some_and(|key| lp.common.lv.bodies.armor_stands.contains(key));
            let ignite = arrow
                .arrow
                .as_ref()
                .is_some_and(|a| a.on_fire())
                .then_some(5.0);
            let info = ProjectileHitInfo::from_projectile(
                &shot_base,
                arrow,
                self.projectile_damage_type(lp, arrow),
                amount,
                ignite,
            );
            match self.projectile_hurts_non_mob(lp, &info, id) {
                NonMobHit::Hurt => {
                    if was_stand {
                        self.shot_post_attack(lp, shot, arrow, who, "minecraft:arrow");
                        self.arrow_post_hurt_effects(lp, arrow, shot, who);
                    }
                    return Ok(EntityHit::Hurt);
                }
                NonMobHit::Refused => return Ok(EntityHit::Refused),
                NonMobHit::NotObject => {}
            }
        }
        let source_kind = self.common.projectile_damage_kind(arrow);
        let attacker_species = match arrow.owner {
            Some(Who::Mob(id)) => self
                .mob_object(lp, id)
                .map(|m| sunrise_sim::mobs::species::vanilla_id(m.species())),
            _ => None,
        };
        let source = Damage {
            kind: source_kind,
            attacker: arrow.owner,
            from: Some([arrow.previous.x, arrow.previous.y, arrow.previous.z]),
            attacker_species,
            direct: Some(arrow.entity_type()),
            // `SulfurCube.hurtServer` primes for a burning arrow-type direct entity (#6475).
            direct_on_fire: arrow.arrow.as_ref().is_some_and(|a| a.on_fire()),
        };
        let aim = self.attacker_aim(lp, source.attacker);
        let player_fire = lp.common.pl.player.as_ref().map(|pl| pl.fire_ticks);
        let mob_fire = match who {
            Who::Mob(id) => self
                .mob_key_by_id(lp, id)
                .and_then(|key| Some((key, lp.common.lv.store.base(key)?.fire_ticks))),
            Who::Player => None,
        };
        fn same_target_of(
            lp: &crate::game::server_side::ServerTurn,
            target_key: Option<EntityKey>,
        ) -> Option<(EntityKey, &Mob)> {
            let key = target_key?;
            lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
            let m = lp.common.lv.bodies.mobs.get(key)?;
            Some((key, m))
        }
        let target_key = mob_fire.map(|(key, _)| key);
        let mut dodged = false;
        if arrow.arrow.as_ref().is_some_and(|a| a.on_fire()) {
            self.handle_mob_events(lp, vec![MobEvent::Ignite(who, 5)])?;
        }
        let hurt = match who {
            Who::Player => {
                let hurt = self.arrow_hits_player(lp, amount, arrow);
                if hurt && arrow.arrow.as_ref().is_some_and(|a| (a.pierce as i8) <= 0) {
                    lp.pl.combat.0.stuck.add_arrow();
                }
                hurt
            }
            Who::Mob(id) => {
                let hurt =
                    self.damage_projectile_with_weapon(lp, shot, arrow, id, amount, source, aim);
                // Enderman.projectileReceivesSideEffectsOnHit(false) is always false, even when
                // damage was refused by invulnerability or boat/passenger constraints.
                dodged = !hurt
                    && same_target_of(lp, target_key)
                        .is_some_and(|(_, m)| m.species() == Species::Enderman);
                if arrow.owner == Some(Who::Player) {
                    if hurt
                        && let Some((key, m)) = same_target_of(lp, target_key)
                        && let Some(base) = lp.common.lv.store.base(key)
                        && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
                    {
                        let victim = self.mob_entity(lp, m, base, synced);
                        let direct = sunrise_sim::advancements::EntityView {
                            kind: if arrow.is_spectral_arrow() {
                                "minecraft:spectral_arrow"
                            } else {
                                "minecraft:arrow"
                            }
                            .into(),
                            position: shot_base.position().components(),
                            ..Default::default()
                        };
                        self.player_hit(lp, &victim, "minecraft:arrow", Some(direct), amount);
                    }
                    if hurt
                        && let Some((key, m)) = same_target_of(lp, target_key)
                        && let Some(base) = lp.common.lv.store.base(key)
                        && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
                    {
                        let dead = !synced.alive();
                        let victim = self.mob_entity(lp, m, base, synced);
                        let piercing = arrow.arrow.as_ref().is_some_and(|a| (a.pierce as i8) > 0);
                        if piercing {
                            if dead && let Some(a) = arrow.arrow.as_mut() {
                                a.pierced_killed.push(victim);
                            }
                            let victims: Vec<_> = arrow
                                .arrow
                                .as_ref()
                                .map(|a| a.pierced_killed.clone())
                                .unwrap_or_default();
                            let weapon = arrow
                                .arrow
                                .as_ref()
                                .and_then(|a| a.fired_from_weapon.clone());
                            self.trigger_killed_by_arrow(lp, &victims, weapon.as_ref());
                        } else if dead {
                            let weapon = arrow
                                .arrow
                                .as_ref()
                                .and_then(|a| a.fired_from_weapon.clone());
                            self.trigger_killed_by_arrow(lp, &[victim], weapon.as_ref());
                        }
                    }
                }
                hurt
            }
        };
        let target_present = match who {
            Who::Player => lp.common.pl.player.is_some(),
            Who::Mob(_) => same_target_of(lp, target_key).is_some(),
        };
        let velocity = shot_base.velocity;
        let horizontal_len = (velocity.x * velocity.x + velocity.z * velocity.z).sqrt();
        let resistance = match who {
            Who::Player => lp
                .common
                .pl
                .player
                .as_mut()
                .and_then(|pl| pl.attribute("minecraft:knockback_resistance").ok())
                .unwrap_or(0.0),
            Who::Mob(id) => self
                .mob_object(lp, id)
                .map_or(0.0, |m| m.knockback_resistance()),
        };
        let knockback = if !hurt || !target_present {
            0.0
        } else if let Some(weapon) = arrow
            .arrow
            .as_ref()
            .and_then(|a| a.fired_from_weapon.as_ref())
        {
            let (victim, kind) = match who {
                Who::Player => (self.own_entity_id(lp) as u32, "minecraft:player".to_owned()),
                Who::Mob(id) => (
                    id,
                    self.mob_object(lp, id)
                        .map_or_else(String::new, |m| m.kind.id.clone()),
                ),
            };
            let attack = self.projectile_attack(lp, shot, arrow);
            let source = sunrise_sim::health::mob_source(&source, &attack);
            let ctx = attack.enchantment_context(source, &kind);
            self.evaluate_weapon_value(lp, weapon, "minecraft:knockback", Some(victim), ctx, 0.0)
        } else {
            arrow.bonus.punch as f32
        };
        // AbstractArrow.doKnockback: normalize horizontal velocity (`len >= 1e-5f`), scale, check > 0.
        let push = f64::from(knockback) * 0.6 * (1.0 - resistance).max(0.0);
        if hurt && push > 0.0 && horizontal_len >= f64::from(1.0e-5_f32) {
            let mx = (velocity.x / horizontal_len) * push;
            let mz = (velocity.z / horizontal_len) * push;
            if mx * mx + mz * mz > 0.0 {
                self.handle_mob_events(
                    lp,
                    vec![MobEvent::Push {
                        target: who,
                        velocity: [mx, 0.1, mz],
                    }],
                )?;
            }
        }
        if hurt {
            if target_present {
                if let Some(deferred) = deferred {
                    *deferred = Some(LandedPlayerArrow {
                        victim: self.own_entity_id(lp) as u32,
                        shot,
                        attack: self.current_attack(lp),
                        arrow: arrow.clone(),
                    });
                } else {
                    self.shot_post_attack(lp, shot, arrow, who, "minecraft:arrow");
                    self.arrow_post_hurt_effects(lp, arrow, shot, who);
                }
                if who == Who::Player {
                    self.arrow_hit_sound_to_shooter(lp, arrow_key, arrow);
                }
            }
            return Ok(EntityHit::Hurt);
        }
        if !dodged {
            match who {
                Who::Player => {
                    if let (Some(pl), Some(ticks)) = (lp.common.pl.player.as_mut(), player_fire) {
                        pl.set_remaining_fire_ticks(ticks);
                    }
                }
                Who::Mob(_) => {
                    if let Some((key, ticks)) = mob_fire
                        && lp.common.lv.store.is_live(key)
                        && lp.common.lv.bodies.mobs.contains(key)
                        && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key)
                    {
                        actor.set_fire_ticks(ticks);
                    }
                }
            }
        }
        Ok(arrow_miss(dodged))
    }
    /// Animal.spawnChildFromBreeding
    pub(in crate::game) fn deliver_breed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: MobEvent,
        at_tick_boundary: bool,
    ) {
        let MobEvent::Breed {
            parent,
            partner,
            equine,
            parent_variant,
            wolf_voice,
            experience,
        } = event
        else {
            unreachable!("only the breed event is delivered here");
        };
        let child = self.breed(
            lp,
            parent,
            partner,
            equine,
            parent_variant,
            wolf_voice,
            experience,
            at_tick_boundary,
        );
        if at_tick_boundary {
            for (id, other) in [(parent, partner), (partner, parent)] {
                if let Some(mob) = self.mob_object_mut(lp, id) {
                    sunrise_sim::mobs::animal_brain::forget_breed_target(mob, other);
                }
            }
        }
        self.native_entity_breed(lp, parent, partner, child);
    }

    pub fn breed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: u32,
        partner: u32,
        equine: Option<Box<sunrise_sim::mobs::equine::Offspring>>,
        parent_variant: Option<bool>,
        wolf_voice: Option<
            sunrise_sim::lan::data::RegistryRef<sunrise_sim::mobs::variants::WolfSoundVariant>,
        >,
        experience: sunrise_sim::mobs::BreedExperience,
        at_tick_boundary: bool,
    ) -> Option<u32> {
        let p_key = self.mob_key_by_id(lp, parent)?;
        let p_base = *lp.common.lv.store.base(p_key)?;
        let p = lp.common.lv.bodies.mobs.get(p_key).cloned()?;
        let p_synced = lend_mob_synced(&lp.common.lv.store, p_key)?;
        let q = self.mob_object(lp, partner).cloned();
        let q_synced = self
            .mob_key_by_id(lp, partner)
            .and_then(|key| lend_mob_synced(&lp.common.lv.store, key));
        if p.species() == Species::Sniffer {
            self.finalize_breeding(
                lp,
                p_key,
                &p,
                &p_base,
                partner,
                None,
                OrbOrder::BeforeChild,
                false,
            );
            self.lay_sniffer_egg(lp, &p, &p_base);
            return None;
        }
        if matches!(p.species(), Species::Turtle | Species::Frog) {
            self.finalize_breeding(
                lp,
                p_key,
                &p,
                &p_base,
                partner,
                None,
                OrbOrder::BeforeChild,
                false,
            );
            self.award_breeding_experience(lp, parent, p_base.position().components());
            return None;
        }
        let coin = if sunrise_sim::mobs::draws_parent_variant(p.species()) {
            match parent_variant {
                Some(choice) => choice,
                None => lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(p_key)?
                    .random
                    .next_boolean(),
            }
        } else {
            false
        };
        let rabbit_variant = self.common.bred_rabbit_variant(
            &mut lp.common,
            lp.lv.streaming.biome_zoom,
            p_key,
            &p,
            &p_base,
            q.as_ref(),
        );
        let axolotl = if p.species() == Species::Axolotl {
            let other = q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
            lp.common.lv.bodies.mobs.get_mut(p_key).map(|m| {
                if m.random.next_int_bound(1200).unwrap_or(1) == 0 {
                    let _ = m.random.next_int_bound(1);
                    4
                } else if m.random.next_boolean() {
                    p.extra.variant
                } else {
                    other
                }
            })
        } else {
            None
        };
        let mooshroom = if p.species() == Species::Mooshroom {
            let mate = q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
            let own = p.extra.variant;
            lp.common.lv.bodies.mobs.get_mut(p_key).map(|m| {
                if own == mate && m.random.next_int_bound(1024).unwrap_or(1) == 0 {
                    if own == 1 { 0 } else { 1 }
                } else if m.random.next_boolean() {
                    own
                } else {
                    mate
                }
            })
        } else {
            None
        };
        let kind = match (p.species(), q.as_ref().map(|q| q.species())) {
            (Species::Horse, Some(Species::Donkey)) | (Species::Donkey, Some(Species::Horse)) => {
                "minecraft:mule".to_owned()
            }
            _ => p.kind.id.clone(),
        };
        let mut child = self.create_mob_reason(
            lp,
            &kind,
            p_base.position().components(),
            true,
            SpawnSite::Raw,
            Some(0.0),
        );
        if let Some(NewMob {
            mob: child,
            synced: child_synced,
            ..
        }) = child.as_mut()
        {
            let other_synced = q_synced.as_ref().unwrap_or(&p_synced);
            let coin_synced = if coin { &p_synced } else { other_synced };
            'offspring: {
                spawning::bred_offspring(child, child_synced);
                if p.species() == Species::Fox {
                    child.extra.set_main_hand(None);
                }
                if p.species() == Species::Goat {
                    if let Some(species) = child_synced.species_mut() {
                        species.set_horns([true; 2]);
                    }
                    sunrise_sim::mobs::finalize::goat_init_memories(
                        child,
                        lp.common.lv.world.random.get_mut(),
                    );
                    let pick_parent = lp.common.lv.world.random.get_mut().next_boolean();
                    let parent_screams = if pick_parent { &p_synced } else { other_synced }
                        .species()
                        .and_then(|s| s.screaming())
                        .unwrap_or(false);
                    let screaming =
                        parent_screams || lp.common.lv.world.random.get_mut().next_double() < 0.02;
                    if let Some(species) = child_synced.species_mut() {
                        species.set_screaming(screaming);
                    }
                }
                if let Some(o) = equine {
                    sunrise_sim::mobs::equine::apply_offspring(child, child_synced, &o);
                    break 'offspring;
                }
                if sunrise_sim::mobs::camel::is_camel(p.species()) {
                    break 'offspring;
                }
                if p.species() == Species::Cat {
                    let other = q.as_ref().unwrap_or(&p);
                    if let (Some(v), Some(species)) = (
                        coin_synced.species().and_then(|s| s.cat_variant()),
                        child_synced.species_mut(),
                    ) {
                        species.set_cat_variant(v);
                    }
                    if p.extra.tame {
                        child.extra.tame = true;
                        child.extra.owner = p.extra.owner;
                        let mixed = dye_mix(
                            &self.common.loop_context,
                            server_world_recipes!(self),
                            lp.common.lv.world.random.get_mut(),
                            p.extra.color,
                            other.extra.color,
                        );
                        child.extra.color = mixed;
                    }
                    break 'offspring;
                }
                if p.species() == Species::Wolf {
                    let other = q.as_ref().unwrap_or(&p);
                    if let (Some(v), Some(species)) = (
                        coin_synced.species().and_then(|s| s.wolf_variant()),
                        child_synced.species_mut(),
                    ) {
                        species.set_wolf_variant(v);
                    }
                    if p.extra.tame {
                        sunrise_sim::mobs::tame::set_tame(child, child_synced, true);
                        child.extra.owner = p.extra.owner;
                        let mixed = dye_mix(
                            &self.common.loop_context,
                            server_world_recipes!(self),
                            lp.common.lv.world.random.get_mut(),
                            p.extra.color,
                            other.extra.color,
                        );
                        child.extra.color = mixed;
                    }
                    if let (Some(v), Some(species)) = (
                        wolf_voice.or_else(|| self.bred_wolf_voice(lp, parent)),
                        child_synced.species_mut(),
                    ) {
                        species.set_wolf_sound_variant(v);
                    }
                    break 'offspring;
                }
                if p.species() == Species::Panda {
                    sunrise_sim::mobs::panda::inherit(
                        child,
                        child_synced,
                        &p,
                        q.as_ref().unwrap_or(&p),
                    );
                    break 'offspring;
                }
                if let Some(variant) = axolotl {
                    child.extra.variant = variant;
                    child.persistent = true;
                    break 'offspring;
                }
                if p.species() == Species::Nautilus && p.extra.tame {
                    child.extra.tame = true;
                    child.extra.owner = p.extra.owner;
                    child.persistent = true;
                }
                match p.species() {
                    Species::Pig => {
                        if let (Some(v), Some(species)) = (
                            coin_synced.species().and_then(|s| s.pig_variant()),
                            child_synced.species_mut(),
                        ) {
                            species.set_pig_variant(v);
                        }
                    }
                    Species::Cow => {
                        if let (Some(v), Some(species)) = (
                            coin_synced.species().and_then(|s| s.cow_variant()),
                            child_synced.species_mut(),
                        ) {
                            species.set_cow_variant(v);
                        }
                    }
                    Species::Chicken => {
                        if let (Some(v), Some(species)) = (
                            coin_synced.species().and_then(|s| s.chicken_variant()),
                            child_synced.species_mut(),
                        ) {
                            species.set_chicken_variant(v);
                        }
                    }
                    _ => {
                        child.extra.variant = p.extra.variant;
                        if sunrise_sim::mobs::draws_parent_variant(p.species())
                            && p.species() != Species::Cat
                            && !coin
                        {
                            child.extra.variant =
                                q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
                        }
                    }
                }
                if let Some(variant) = rabbit_variant {
                    child.extra.variant = variant;
                }
                if let Some(variant) = mooshroom {
                    child.extra.variant = variant;
                }
                if p.species() == Species::Sheep {
                    let other = q.as_ref().unwrap_or(&p);
                    let mixed = dye_mix(
                        &self.common.loop_context,
                        server_world_recipes!(self),
                        lp.common.lv.world.random.get_mut(),
                        p.extra.color,
                        other.extra.color,
                    );
                    child.extra.color = mixed;
                }
            }
        }
        let listened = mod_api::__private::listened(mod_api::HookId::BabyEntitySpawn);
        let accepted = if listened {
            let feeders = [parent, partner].map(|id| self.living_love(lp, id));
            let player = feeders
                .into_iter()
                .flatten()
                .find_map(|conn| match conn {
                    Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
                        guest
                            .placed_in(lp.common.lv.dim().id())
                            .then_some((guest.uuid, guest.entity_id))
                    }
                    conn if conn == self.server.players.actor_conn()
                        && lp.common.pl.player.is_some() =>
                    {
                        Some((self.native_acting_id(lp), self.own_entity_id(lp)))
                    }
                    _ => None,
                })
                .map_or((None, None), |(uuid, id)| (Some(uuid), Some(id)));
            let constraint = if p.species() == Species::Fox {
                super::native_pending_children::ChildConstraint::BreedingFox
            } else {
                super::native_pending_children::ChildConstraint::BreedingAgeable
            };
            match self.breed_with_listeners(lp, parent, partner, player, child, constraint) {
                super::pending_births::BreedOutcome::Accepted(baby) => baby,
                super::pending_births::BreedOutcome::Cancelled => {
                    let parent_key = self.mob_key_by_id(lp, parent);
                    let partner_key = self.mob_key_by_id(lp, partner);
                    breeding_credit(
                        |k| {
                            if lp
                                .common
                                .lv
                                .bodies
                                .living(k)
                                .is_some_and(|c| c.love.is_some())
                            {
                                self.edit_living(lp, k, |c| c.love.take())
                            } else {
                                None
                            }
                        },
                        parent_key,
                        partner_key,
                    );
                    for id in [parent, partner] {
                        let Some(key) = self.mob_key_by_id(lp, id) else {
                            continue;
                        };
                        self.with_mob_turn(lp, key, |t| {
                            sunrise_sim::mobs::finalize::set_age(
                                t.mob, t.base, t.synced, 6000, None,
                            );
                            t.mob.extra.in_love = 0;
                        });
                    }
                    return None;
                }
            }
        } else {
            child.map(|child| self.stash_breeding_child(lp, child))
        };
        let (mut pending, action) = accepted?;
        let (live_key, live_parent, live_base) = self
            .mob_key_by_id(lp, parent)
            .and_then(|key| {
                let lv = &lp.common.lv;
                Some((key, lv.bodies.mobs.get(key)?.clone(), *lv.store.base(key)?))
            })
            .unwrap_or((p_key, p, p_base));
        let fox = live_parent.species() == Species::Fox;
        let order = if sunrise_sim::mobs::orb_after_child(live_parent.species()) {
            OrbOrder::AfterChild
        } else {
            OrbOrder::BeforeChild
        };
        if fox {
            let parent_cause = self
                .living_love(lp, parent)
                .and_then(|conn| self.killer_uuid(lp, conn));
            let partner_cause = self
                .living_love(lp, partner)
                .and_then(|conn| self.killer_uuid(lp, conn));
            sunrise_sim::mobs::fox::trust_breeders(
                &mut pending.synced,
                parent_cause.map(sunrise_sim::lan::playerdata::uuid_ints),
                partner_cause.map(sunrise_sim::lan::playerdata::uuid_ints),
            );
            self.finalize_breeding(
                lp,
                live_key,
                &live_parent,
                &live_base,
                partner,
                Some((&pending.mob, &pending.base, pending.synced.read())),
                order,
                listened || at_tick_boundary,
            );
        }
        let child = &mut pending.mob;
        let child_base = &mut pending.base;
        sunrise_sim::mobs::finalize::set_baby(child, child_base, &mut pending.synced, true);
        sunrise_sim::mobs::living::teleports::snap_to(child, child_base, live_base.position());
        child_base.yaw = 0.0;
        child_base.pitch = 0.0;
        child.body_yaw = 0.0;
        child.head_yaw = 0.0;
        let mut old = child.server_old();
        old.yaw = 0.0;
        old.body_yaw = 0.0;
        old.head_yaw = 0.0;
        old.pitch = 0.0;
        child.set_server_old(old);
        if !fox {
            self.finalize_breeding(
                lp,
                live_key,
                &live_parent,
                &live_base,
                partner,
                Some((&pending.mob, &pending.base, pending.synced.read())),
                order,
                listened || at_tick_boundary,
            );
        }
        let at = live_base.position().components();
        if order == OrbOrder::BeforeChild {
            self.breeding_orb(lp, parent, at, experience);
        }
        let child = self.issue_pending_child(lp, pending, action);
        let joined = self.insert_spawned_mob(lp, child).map(|joined| {
            self.lan_add_joined_batch(lp, &joined.keys);
            joined.id
        });
        if order == OrbOrder::AfterChild {
            self.mob_event_particles(lp, parent, 18);
            self.breeding_orb(lp, parent, at, experience);
        }
        joined
    }
    pub(in crate::game) fn complete_mob_hurt_with_weapon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut hurt: bool,
        weapon: Option<&ItemStack>,
    ) -> Option<(EntityKey, bool)> {
        use sunrise_sim::{health::HitLend, mobs::MobHurtAction};

        lp.common.lv.bodies.mobs.get(key)?;
        let id = lp.common.lv.store.base(key)?.id.get();
        while self
            .server
            .paused_mob_hurt
            .0
            .as_ref()
            .is_some_and(|hit| hit.victim == id && hit.key == key)
        {
            let mut paused = *self
                .server
                .paused_mob_hurt
                .0
                .take()
                .expect("matching paused hit");
            // Nested hits from this callback are independent of the suspended hit.
            if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) {
                mob.release_hurt_pause();
            }
            match paused.action {
                MobHurtAction::Wake => self.wake_villager(lp, id),
                MobHurtAction::AwardResistance { player, tenths } => {
                    self.award_custom_stat_for(lp, player, "damage_dealt_resisted", tenths);
                }
            }
            // Owner callbacks can remove the victim; a stale key resolves to nothing.
            let mut base = *lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
            lp.common.lv.bodies.mobs.get(key)?;
            let attack = std::mem::take(&mut paused.attack);
            let plan = self.prepare_knockback_credit(lp, id as i32, paused.attacker(), &attack);
            self.journal_living(lp, key);
            let kind = lp.common.lv.bodies.mobs.get(key)?.kind.id.clone();
            let clocks = self.common.ui.clocks.loot_values();
            let mut breach = super::mace::breach_modifier(
                weapon,
                &kind,
                paused.source_kind(),
                server_world_items!(self),
                &server_world_stations!(self).enchantments,
                &clocks,
            );
            // The paused hit carries its setup's decision: an attacker id only if it was lent then.
            let lent_key = paused
                .lent_attacker
                .and_then(|id| super::native_mob_refs::mob_key(lp, id as u32));
            let mut lent_base = lent_key.and_then(|k| lp.common.lv.store.base(k).copied());
            let mut synced = lend_mob_synced(&lp.common.lv.store, key)?;
            let hit_dim = lp.common.lv.dim();
            let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
            let (mob, lend) = if let Some((other, other_base)) =
                lent_key.zip(lent_base.as_mut()).filter(|&(k, _)| k != key)
            {
                let other_synced = mob_synced_ref(&lp.common.lv.store, other);
                let (mob, attacker) = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_pair_mut(key, other)
                    .expect("distinct hit and attacker");
                (
                    mob,
                    other_synced.and_then(|s| HitLend::mob(attacker, other_base, s)),
                )
            } else {
                (
                    lp.common.lv.bodies.mobs.get_mut(key)?,
                    paused.lent_attacker.and_then(|id| {
                        HitLend::attacking_player(
                            lp.common.pl.player.as_deref_mut(),
                            id,
                            &lp.common.pl.potion_effects,
                            acting_equipment!(lp.common.pl),
                        )
                    }),
                )
            };
            hurt = mob.resume_hurt(
                &mut base,
                &mut synced,
                crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                    self,
                    &attack,
                    &mut credit,
                    lend
                ),
                paused,
                weapon.map(|_| &mut breach as &mut _),
            );
            drop((credit, breach));
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
            if let Some((other, other_base)) = lent_key.zip(lent_base).filter(|&(k, _)| k != key) {
                self.commit_base(lp, other, &other_base);
            }
        }
        Some((key, hurt))
    }
    /// [`Self::convert_to`] for a conversion its mob made during its own tick, before the rest
    /// of that tick moved it: `at_conversion` is the mob as it was then, and the new mob takes
    /// its place and motion from it (`conversion::motion_at`), the rest from the original as
    /// the events before this one left it.
    pub(in crate::game) fn convert_to_moved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from_key: EntityKey,
        from: &Mob,
        kind: &str,
        params: sunrise_sim::mobs::conversion::Params,
        pre_checked: bool,
        at_conversion: Option<(&Mob, &EntityBase, MobSyncedRef<'_>)>,
        after: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, &mut Mob),
    ) -> Option<u32> {
        if !lp.common.lv.store.is_live(from_key) || !lp.common.lv.bodies.mobs.contains(from_key) {
            return None;
        }
        let from_id = lp.common.lv.store.base(from_key)?.id.get();
        self.edit_server(lp)
            .clear_life_bits(from_key, RuntimeBits::REMOVAL_PENDING);
        let t = self.common.res.mob_types().get(kind).cloned()?;
        let mut cancel = false;
        let from_kind = (mod_api::__private::listened(mod_api::HookId::LivingConversionPre)
            || mod_api::__private::listened(mod_api::HookId::LivingConversionPost))
        .then(|| sunrise_gameplay_common::game::native_hooks::mob_kind(from));
        if !pre_checked && let Some(from_kind) = &from_kind {
            self.native_living_conversion_pre(lp, from_id, from_kind, kind, &mut cancel);
        }
        if cancel || !lp.common.lv.store.is_live(from_key) {
            return None;
        }
        let mut from = lp.common.lv.bodies.mobs.get(from_key)?.clone();
        let mut from_base = *lp.common.lv.store.base(from_key)?;
        let mut from_synced = lend_mob_synced(&lp.common.lv.store, from_key)?;
        if let Some((at, at_base, at_synced)) = at_conversion {
            sunrise_sim::mobs::conversion::motion_at(
                &mut from,
                &mut from_base,
                &mut from_synced,
                at,
                at_base,
                at_synced,
            );
        }
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let mut new = Self::unadmitted_mob(
            id,
            sunrise_sim::save::random_uuid(),
            from_base.position(),
            Mob::new(t, from_base.yaw),
        )?;
        new.base.yaw = from_base.yaw;
        new.synced = MobSyncedWork::for_mob(&new.mob, Some(world_variants!(self)));
        sunrise_sim::mobs::conversion::single(
            &from,
            &from_base,
            from_synced.read(),
            &mut new.mob,
            &mut new.base,
            &mut new.synced,
            params,
        );
        self.transfer_conversion_identity(lp, from_id, id, new.base.uuid);
        if matches!(from.species(), Species::Zombie | Species::Husk) {
            let at = from_base.position().components();
            let special = self.common.local_difficulty(&lp.common, at).special();
            sunrise_sim::mobs::finalize::zombie_attributes(
                &mut new.mob,
                &mut new.synced,
                special,
                sunrise_sim::mobs::spawn_rules::Reason::Conversion,
            );
        }
        let mut nauseous = false;
        match (from.species(), kind) {
            (Species::Tadpole, "minecraft:frog") | (Species::Villager, "minecraft:witch") => {
                if !self.finalize_with(lp, &mut new, SpawnReason::Conversion, None) {
                    self.forget_entity(lp, id);
                    return None;
                }
                new.mob.persistent = true;
            }
            (Species::Pig, "minecraft:zombified_piglin") => {
                let old = lp.common.lv.bodies.mobs.get_mut(from_key)?;
                sunrise_sim::mobs::conversion::pig_thunder_hit(old, &mut new.mob);
            }
            (Species::Hoglin, "minecraft:zoglin")
            | (Species::Piglin | Species::PiglinBrute, "minecraft:zombified_piglin") => {
                nauseous = true;
            }
            _ => {}
        }
        after(self, lp, &mut new.mob);
        let NewMob {
            base,
            cold,
            mob,
            synced,
            rides,
            mut created,
        } = new;
        let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
        self.seat_pending_rides(lp, &rides);
        self.copy_conversion_attachments(lp, from_id, id, kind);
        if !self.announce_fresh_join(lp, key, id) {
            return None;
        }
        // Only move riders once the new mob's join has succeeded.
        self.convert_riding(lp, from_id, id);
        self.seat_mob(lp, id);
        if nauseous {
            // `finishConversion` calls the hooked `LivingEntity.addEffect` on the resident mob.
            self.add_mob_effect(
                lp,
                id,
                sunrise_level::effects::EffectInstance::new("nausea", 200, 0),
                None,
            );
        }
        let transformed = lp.common.lv.bodies.mobs.get(key)?;
        let transformed_kind = from_kind.as_ref().map(|_| transformed.kind.id.clone());
        if let (Some(from_kind), Some(transformed_kind)) = (from_kind, transformed_kind) {
            self.native_living_conversion_post(lp, from_id, &from_kind, id, &transformed_kind);
        }
        created.insert(0, key);
        self.lan_add_joined_batch(lp, &created);
        self.discard_converted_mob(lp, from_key);
        Some(id)
    }
    /// A server-built mob not yet admitted: wire id `id` and `uuid`, at `at` facing `mob.previous_yaw`.
    pub(in crate::game) fn unadmitted_mob(
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        mob: Mob,
    ) -> Option<NewMob> {
        let kind = mod_api::__private::resolved_entity_type_key(&mob.kind.id)?;
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id)?,
            kind,
            uuid,
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        base.yaw = mob.server_old().yaw;
        let synced = MobSyncedWork::for_mob(&mob, None);
        Some(NewMob {
            base,
            cold: sunrise_sim::store::cold::ColdBase::new(),
            mob,
            synced,
            rides: Vec::new(),
            created: Vec::new(),
        })
    }
    pub(in crate::game) fn create_mob_reason(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
        fixed_yaw: Option<f32>,
    ) -> Option<NewMob> {
        let kind = if kind.contains(':') {
            kind.to_owned()
        } else {
            format!("minecraft:{kind}")
        };
        let t = self.common.res.mob_types().get(&kind).cloned()?;
        let id = commit_next_entity_id(&mut self.server.next_entity);
        // Yaw follows the vanilla creation path, whether or not SpawnSite allows finalizeSpawn.
        let yaw = match (fixed_yaw, site) {
            (Some(yaw), _) => yaw,
            (None, SpawnSite::Finalizing(SpawnReason::Command)) => 0.0,
            (None, SpawnSite::Finalizing(SpawnReason::SpawnItemUse | SpawnReason::Dispenser)) => {
                sunrise_level::camera_math::wrap_degrees(
                    lp.common.lv.world.random.get_mut().next_float() * 360.0,
                )
            }
            _ => lp.common.lv.world.random.get_mut().next_float() * 360.0,
        };
        // Entity.random draws the UUID first; species constructor draws continue from it.
        let (own, uuid) = sunrise_sim::mobs::living_random();
        let mut new = Self::unadmitted_mob(
            id,
            uuid,
            Vec3::new(at[0], at[1], at[2]),
            Mob::with_random(t, yaw, own),
        )?;
        new.synced = MobSyncedWork::for_mob(&new.mob, Some(world_variants!(self)));
        // `EntityType.create` constructs the mob before `finalizeSpawn`.
        self.initialize_unpublished_mob(lp, id, &kind);
        self.flush_unjoined_mob_parts(lp, id, &mut new.mob);
        new.mob.persistent = persistent;
        match site {
            SpawnSite::Raw => return Some(new),
            SpawnSite::Finalizing(reason) => {
                if !self.finalize_with(lp, &mut new, reason, None) {
                    return self.discard_unjoined_mob(lp, id);
                }
            }
            // A plain spawn finalizes as a summoned one (vanilla's /summon and egg path).
            SpawnSite::Plain => {
                let difficulty = self
                    .common
                    .local_difficulty(&lp.common, new.base.position().components());
                self.finalize_plain(
                    lp,
                    &mut new,
                    &difficulty,
                    sunrise_sim::mobs::spawn_rules::Reason::MobSummoned,
                );
            }
        }
        Some(new)
    }
    /// `LivingEntity.dropFromGiftLootTable` with the mob as `this`; whether anything dropped.
    pub(in crate::game::server_side) fn drop_gift_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        table: &'static str,
        at: [f64; 3],
    ) -> bool {
        let origin = self
            .mob_key_by_id(lp, mob)
            .and_then(|key| lp.common.lv.store.base(key))
            .map(|base| base.position().components());
        let stacks = self
            .roll_table_at(
                lp,
                table,
                origin,
                None,
                Some(super::commands::Target::Mob(mob)),
                0.0,
            )
            .unwrap_or_default();
        let dropped = !stacks.is_empty();
        for d in stacks {
            // The ItemEntity constructor's motion, from the entity's own
            // random (not the level's).
            self.spawn_item_own(lp, d, at, 10);
        }
        dropped
    }
    /// `MobEffectUtil.addEffectToPlayersAround` for an elder guardian:
    /// mining fatigue III for five minutes unless a stronger or longer one
    /// is on, with the curse sound and the elder's apparition.
    pub(in crate::game::server_side) fn elder_curse(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        silent: bool,
    ) {
        let mut cursed = Vec::new();
        self.for_each_player(lp, |g, lp| {
            if g.elder_curse_player(lp, at, silent) {
                cursed.push(g.server.players.actor_conn());
            }
        });
        // A guest's client shows the apparition and plays the curse itself
        // (ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT), the sound only
        // for 1: `isSilent() ? 0.0F : 1.0F`.
        if let Some(host) = self.server.lan.as_ref() {
            for conn in cursed.into_iter().flatten() {
                host.hub.send_to(
                    conn,
                    &sunrise_protocol::packets::play::Clientbound::GameEvent(
                        sunrise_protocol::packets::play::GameEvent {
                            event: sunrise_sim::lan::hub::game_event::GUARDIAN_ELDER_EFFECT,
                            param: sunrise_sim::mobs::guardian::elder_curse_param(silent),
                        },
                    ),
                );
            }
        }
    }
    /// The curse on the player in place; whether it took.
    pub(in crate::game::server_side) fn elder_curse_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        silent: bool,
    ) -> bool {
        if lp.common.pl.creative || self.common.spectator(&lp.common) {
            return false;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return false;
        };
        let d = p.position.subtract(Vec3::new(at[0], at[1], at[2]));
        if d.x * d.x + d.y * d.y + d.z * d.z >= 2500.0 || p.health.dead_or_dying() {
            return false;
        }
        // The player's effects are kept by their bare name. A curse as strong
        // that won't end within the next minute stays (endsWithin(1199)).
        let active = lp.common.pl.potion_effects.get("mining_fatigue");
        if active.is_some_and(|e| e.amplifier >= 2 && !e.ends_within(1199)) {
            return false;
        }
        self.give_player_effect(lp, "minecraft:mining_fatigue", 6000, 2);
        let _ = silent;
        true
    }
    /// Whether the chunk's own status is entity-ticking (block coordinates), whatever the
    /// simulation distance: the chunks whose entities are on `ServerLevel`'s entity tick list
    /// (`Visibility.fromFullChunkStatus`), so they check despawning.
    pub fn entity_tick_listed_area(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        move |x, z| levels.loaded_entity_ticking(x >> 4, z >> 4)
    }
    /// `DistanceManager.inEntityTickingRange` in an entity-ticking chunk
    /// (block coordinates), from every player's tickets (`update_chunk_tickets`).
    pub fn entity_ticking_area(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        move |x, z| levels.entity_ticking_at(x, z)
    }
    /// Complete `AbstractArrow.stepMoveAndHit` for any non-trident arrow entity hit batch.
    pub(in crate::game::server_side) fn finish_arrow_step(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        arrow_key: EntityKey,
        mut arrow: Projectile,
        first_who: Who,
        first_at: Vec3,
        mut deferred: Option<&mut Option<LandedPlayerArrow>>,
    ) -> Result<()> {
        let step = arrow.arrow.as_mut().and_then(|a| a.pierce_step.take());
        let (step_end, step_block, remaining) = match step {
            Some(s) => (Some(s.end), s.block, s.remaining_hits),
            None => (None, None, Vec::new()),
        };
        let mut batch: Vec<(Who, Vec3)> = std::iter::once((first_who, first_at))
            .chain(remaining)
            .collect();
        let ProjectileFlight {
            id: aid,
            mut pos,
            mut vel,
            mut random,
        } = self
            .projectile_flight(lp, arrow_key)
            .ok_or("a stepping arrow has a live base and its own random")?;
        let hears = self.native_hears_impacts();
        loop {
            let mut breeze_deflected = false;
            for (hit_who, hit_at) in batch {
                if let Who::Mob(id) = hit_who
                    && self
                        .mob_read_by_id(lp, id)
                        .is_some_and(|r| r.synced.alive() && r.mob.species() == Species::Breeze)
                {
                    if arrow.last_deflected_by != Some(id) {
                        super::wind::reverse(&mut arrow, &mut vel, &mut random);
                        arrow.last_deflected_by = Some(id);
                        self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
                        let sound = LevelSound::new(
                            "minecraft:entity.breeze.deflect",
                            [hit_at.x, hit_at.y, hit_at.z],
                            1.0,
                            1.0,
                        )
                        .in_source(SoundSource::Hostile);
                        self.play_bound_sound(sound, id, None);
                    }
                    breeze_deflected = true;
                    break;
                }
                if let Who::Mob(id) = hit_who {
                    self.redirect_projectile(
                        lp,
                        id,
                        arrow.owner,
                        arrow
                            .owner_ref
                            .map(|o| sunrise_sim::lan::playerdata::uuid_ints(o.uuid())),
                        arrow.guest,
                        None,
                    );
                }
                // AbstractArrow.onHitEntity: modifyDamage + ceil before pierce cap, crit RNG after.
                let victim_kind = self.entity_kind_for_who(lp, hit_who);
                let base = self.shot_damage_base(lp, aid, &arrow, victim_kind.as_deref(), hit_who);
                let rounded = arrow.arrow_damage_rounded(vel, base);
                if !sunrise_sim::entities::arrows::record_pierce_hit(&mut arrow, hit_who) {
                    self.projectile_landed_event(
                        lp,
                        aid,
                        arrow.owner,
                        [hit_at.x, hit_at.y, hit_at.z],
                    );
                    break;
                }
                let amount = arrow.arrow_apply_crit(&mut random, rounded) + arrow.bonus.damage;
                self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
                // AbstractArrow.onHitEntity: a living owner's setLastHurtMob after the crit roll.
                self.remember_projectile_target(lp, &arrow, hit_who);
                let outcome = if let Who::Mob(id) = hit_who
                    && let Some(victim_conn) = self.lan_guest_conn_by_id(id)
                {
                    self.arrow_hit_guest_victim(lp, arrow_key, &mut arrow, victim_conn, amount)?
                } else if hit_who == Who::Player {
                    self.arrow_hit_host_victim(
                        lp,
                        arrow_key,
                        &mut arrow,
                        amount,
                        deferred.as_deref_mut(),
                    )?
                } else if let Some(shooter_conn) = arrow
                    .guest
                    .filter(|&c| self.server.players.actor_conn() != Some(c))
                {
                    let res = self.as_player(lp, shooter_conn, |g, lp| {
                        g.arrow_hit_one_entity(lp, arrow_key, &mut arrow, hit_who, amount, None)
                    });
                    if res.is_some()
                        && self
                            .server
                            .lan
                            .as_ref()
                            .and_then(|host| host.hub.guest(shooter_conn))
                            .is_some_and(|guest| guest.participates_online())
                        && let Who::Mob(id) = hit_who
                        && let Some(key) = self.mob_key_by_id(lp, id)
                    {
                        self.set_mob_selected_player(lp, key, shooter_conn);
                    }
                    match res {
                        Some(r) => r?,
                        None => self.arrow_hit_one_entity(
                            lp, arrow_key, &mut arrow, hit_who, amount, None,
                        )?,
                    }
                } else {
                    self.arrow_hit_one_entity(lp, arrow_key, &mut arrow, hit_who, amount, None)?
                };
                if let Some(base) = lp.common.lv.store.base(arrow_key) {
                    pos = base.position();
                    vel = base.velocity;
                }
                sunrise_sim::entities::arrows::apply_pierce_hit(
                    &mut arrow,
                    sunrise_sim::entities::arrows::ArrowBody {
                        id: aid,
                        pos: &mut pos,
                        vel: &mut vel,
                        random: &mut random,
                    },
                    outcome,
                );
                self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
                self.flush_arrow_events(lp, arrow_key, &mut arrow);
                if let Who::Mob(id) = hit_who {
                    self.settle_mob_hurt(lp, id);
                }
                self.settle_hurt_teleports(lp)?;
                self.projectile_landed_event(lp, aid, arrow.owner, [hit_at.x, hit_at.y, hit_at.z]);
                if arrow.arrow.as_ref().is_none_or(|a| a.removed) {
                    break;
                }
            }
            if breeze_deflected
                || step_end.is_none()
                || arrow
                    .arrow
                    .as_ref()
                    .is_none_or(|a| a.removed || a.no_physics || (a.pierce as i8) <= 0)
            {
                break;
            }
            let end = step_end.unwrap();
            let mob_shot = !matches!(arrow.owner, Some(Who::Player));
            let pvp = !mob_shot && super::lan_pvp::meets_players(&arrow.kind);
            let shooter = arrow.guest.filter(|_| !mob_shot).and_then(|c| {
                self.server
                    .lan
                    .as_ref()
                    .and_then(|h| h.hub.guest(c))
                    .map(|g| Who::Mob(g.entity_id as u32))
            });
            if shooter.is_some() {
                arrow.owner = shooter;
            }
            let query = TargetQuery::for_projectile(aid, &arrow, mob_shot || pvp);
            let mut scratch = std::mem::take(&mut self.common.creatures.arrow_hit_scratch);
            let (next_hit, next_rest) = {
                let rain = self.arrow_rain(lp);
                let view = crate::game::server_side::ServerAtRef {
                    g: &*self,
                    lp: &*lp,
                };
                let scene = view.arrow_scene(&rain);
                let live = view.live_proj_world(query, &[]);
                sunrise_sim::entities::arrows::step_pierce_next_live(
                    &mut arrow,
                    sunrise_sim::entities::arrows::ArrowBody {
                        id: aid,
                        pos: &mut pos,
                        vel: &mut vel,
                        random: &mut random,
                    },
                    &scene,
                    &live,
                    end,
                    step_block,
                    hears,
                    &mut scratch,
                )
            };
            self.common.creatures.arrow_hit_scratch = scratch;
            if shooter.is_some() {
                arrow.owner = Some(Who::Player);
            }
            self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
            self.flush_arrow_events(lp, arrow_key, &mut arrow);
            if hears && next_hit != Hit::None {
                let saved = ProjectileSnapshot {
                    key: arrow_key,
                    id: aid,
                    body: arrow.clone(),
                    position: pos,
                    velocity: vel,
                    random: random.clone(),
                };
                let target = self.native_impact_target(lp, next_hit);
                lp.common.lv.bodies.projectiles.insert(arrow_key, arrow);
                let canceled = self.native_projectile_impact_canceled(lp, &saved, next_hit);
                let unchanged = self.projectile_row_is(lp, &saved);
                let Some(taken) = lp.common.lv.bodies.projectiles.remove(arrow_key) else {
                    return Ok(());
                };
                arrow = taken;
                if canceled
                    || self.projectile_removal_pending(lp, aid)
                    || !unchanged
                    || target.is_none()
                    || target != self.native_impact_target(lp, next_hit)
                {
                    break;
                }
            }
            match next_hit {
                Hit::Entity { who: nw, at: na } => {
                    batch = std::iter::once((nw, na)).chain(next_rest).collect();
                }
                Hit::Block {
                    pos: block,
                    at: ba,
                    face,
                } => {
                    if hears {
                        {
                            let rain = self.arrow_rain(lp);
                            let view = crate::game::server_side::ServerAtRef {
                                g: &*self,
                                lp: &*lp,
                            };
                            sunrise_sim::entities::arrows::apply_block_contact(
                                &mut arrow,
                                sunrise_sim::entities::arrows::ArrowBody {
                                    id: aid,
                                    pos: &mut pos,
                                    vel: &mut vel,
                                    random: &mut random,
                                },
                                &view.arrow_scene(&rain),
                                BlockPos::new(block[0], block[1], block[2]),
                            );
                        }
                        self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
                        self.flush_arrow_events(lp, arrow_key, &mut arrow);
                    }
                    if face != [0; 3] {
                        self.projectile_block_impact(
                            lp,
                            &ProjectileHitter::of(&arrow, pos),
                            block,
                            ba,
                            face,
                        )?;
                        self.projectile_breaks_block(lp, aid, &arrow, block);
                        self.target_block_hit(
                            lp,
                            &ProjectileHitter::of(&arrow, pos),
                            block,
                            ba,
                            face,
                        );
                    }
                    self.projectile_block_landed_event(lp, aid, arrow.owner, block);
                    break;
                }
                Hit::None => break,
            }
        }
        let keep = {
            let rain = self.arrow_rain(lp);
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            sunrise_sim::entities::arrows::finish_pierce_tick(
                &mut arrow,
                sunrise_sim::entities::arrows::ArrowBody {
                    id: aid,
                    pos: &mut pos,
                    vel: &mut vel,
                    random: &mut random,
                },
                &view.arrow_scene(&rain),
            )
        };
        self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
        self.flush_arrow_events(lp, arrow_key, &mut arrow);
        if keep {
            self.sweep_projectile_inside(
                lp,
                &mut arrow,
                ProjectileMotion {
                    id: aid,
                    pos,
                    vel: &mut vel,
                    random: &mut random,
                },
            );
            self.commit_projectile_flight(lp, arrow_key, pos, vel, &random, &arrow);
            let from = arrow.previous;
            self.common
                .reinsert_continuing_projectile(&mut lp.common, arrow_key, arrow);
            if let Some(to) = lp.common.lv.store.base(arrow_key).map(|b| b.position()) {
                self.entity_section_step(lp, aid, from.components(), to.components());
            }
        } else if lp
            .common
            .lv
            .store
            .base(arrow_key)
            .is_some_and(|b| !b.is_removed())
        {
            let mut edit = self.edit_server(lp);
            edit.remove(
                arrow_key,
                sunrise_sim::store::base::RemovalReason::Discarded,
            );
            drop(edit);
            crate::game::record_departure!(
                lp.common.lv.dim(),
                aid,
                arrow.entity_type(),
                Some("discarded")
            );
        }
        Ok(())
    }
    pub(in crate::game) fn flush_mob_death_protection(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some(mut hit) = lp
            .common
            .lv
            .bodies
            .mobs
            .get_mut(key)
            .and_then(|mob| mob.take_protected_hurt())
        else {
            return;
        };
        let same_mob = |lp: &crate::game::server_side::ServerTurn| {
            let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
            lp.common.lv.bodies.mobs.contains(key).then_some(*base)
        };
        self.apply_mob_death_protection_effects(lp, id, &hit.stack, &hit.effects);
        let Some(base) = same_mob(lp) else {
            return;
        };
        self.lan_entity_event(lp, id as i32, 35, base.position().components());
        let variants = world_variants!(self);
        let (Some(mob), Some(synced)) = (
            lp.common.lv.bodies.mobs.get_mut(key),
            mob_synced_ref(&lp.common.lv.store, key),
        ) else {
            return;
        };
        hit.before_post(mob, &base, synced, Some(variants));
        if let Some(post) = hit.post.take() {
            let kind = mob.kind.clone();
            self.finish_damage_post(lp, id as i32, &kind.id, post);
        }
        if let Some(mut base) = same_mob(lp)
            && let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key)
            && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
        {
            hit.after_post(mob, &mut base, synced);
            self.commit_base(lp, key, &base);
        }
    }
    /// [`Self::finish_mob_damage_at`] for the mob with wire id `mob_wire`.
    pub(in crate::game) fn finish_mob_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob_wire: u32,
    ) {
        if let Some(key) = self.mob_key_by_id(lp, mob_wire) {
            self.finish_mob_damage_at(lp, key);
        }
    }
    /// Settle a hit while its damage owner still has the level in place.
    pub(in crate::game::server_side) fn finish_mob_damage_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((key, _)) = self.complete_mob_hurt(lp, key, false) else {
            return;
        };
        self.settle_villager_hurt(lp, key);
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        let id = base.id.get();
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        if mob.has_protected_hurt() {
            self.flush_mob_death_protection(lp, id);
            return;
        }
        let Some(hit) = mob.damage_completion.take() else {
            return;
        };
        // Keep the hit apart from the body: the death hooks may remove or revive it.
        let kind = hit.post.as_ref().map(|_| mob.kind.clone());
        if self.latch_entity_died(lp, key)
            && let Some(death) = lp.common.lv.bodies.mobs.get(key).cloned()
            && let Some(synced) = lend_mob_synced(&lp.common.lv.store, key)
        {
            self.mob_die(lp, &death, &base, synced.read());
        }
        if let Some((post, kind)) = hit.post.zip(kind) {
            self.finish_damage_post(lp, id as i32, &kind.id, post);
        }
    }
    pub(in crate::game) fn handle_mob_events_pending(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        actions: &mut NormalMobActions,
    ) -> Result<()> {
        self.handle_mob_events_loop(lp, PendingNormal::Actions(actions))
    }

    fn handle_mob_events_loop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut pending: PendingNormal<'_>,
    ) -> Result<()> {
        while let Some((e, actor)) = pending.pop_step() {
            match e {
                MobEvent::ForPlayer { conn, event } => {
                    let mut event = *event;
                    // Projectiles are spawned in the world rather than run
                    // as a guest, but must retain the selected guest target.
                    if let Some(conn) = conn
                        && let MobEvent::Projectile { projectile: p, .. } = &mut event
                        && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
                        && *target == Some(Who::Player)
                    {
                        *target = self.guest_identity(conn).map(|(_, id)| Who::Mob(id));
                        self.handle_mob_events(lp, vec![event])?;
                    } else if let Some(conn) = conn {
                        if let Some(mob) = actor {
                            self.lan_guest_mob_event(lp, (conn, mob, event));
                        } else {
                            // No nested block-break actor is in scope. A
                            // missing guest must not redirect to another player.
                            if let Some(result) = self.as_player(lp, conn, |game, lp| {
                                game.handle_mob_events(lp, vec![event])
                            }) {
                                result?;
                            }
                        }
                    } else {
                        self.handle_mob_events(lp, vec![event])?;
                    }
                }
                MobEvent::BubbleColumnParticles { pos } => {
                    self.bubble_column_particles(lp, BlockPos::new(pos[0], pos[1], pos[2]))
                }
                MobEvent::LandingDust {
                    state,
                    at,
                    count,
                    speed,
                } => self.server_landing_dust(
                    state,
                    Vec3::new(at[0], at[1], at[2]),
                    count,
                    speed,
                    lp,
                ),
                MobEvent::SquidCycle { mob, at } => self.lan_entity_event(lp, mob as i32, 19, at),
                MobEvent::RabbitHop { mob, at } => self.lan_entity_event(lp, mob as i32, 1, at),
                MobEvent::Drown { mob, at, bubbles } => self.mob_drown(lp, mob, at, bubbles),
                MobEvent::PowderSnowParticle { at, velocity } => {
                    self.snowflake_particle(lp, at, velocity);
                }
                MobEvent::SunProtectionWear { mob } => self.wear_sun_protection(lp, mob),
                MobEvent::ArmorHurt {
                    mob,
                    amount,
                    source,
                } => self.hurt_mob_armor(lp, mob, amount, &source),
                MobEvent::GliderWear { mob, slot } => self.wear_mob_glider(lp, mob, slot),
                MobEvent::EntityEvent { mob, event, at } => {
                    // Ravager.roar (event 69 ends it): with the raw mob_griefing rule (not
                    // canEntityGrief), ROAR_TARGET_WITH_GRIEFING also takes the armor stands.
                    if event == 69
                        && self
                            .common
                            .ui
                            .rules
                            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
                        && let Some(area) = self
                            .mob_and_base(lp, mob)
                            .filter(|(_, m, _)| m.species() == Species::Ravager)
                            .map(|(_, m, base)| m.bounds(base).inflate(Vec3::new(4.0, 4.0, 4.0)))
                    {
                        self.roar_pushes_armor_stands(lp, area, at);
                    }
                    self.lan_entity_event(lp, mob as i32, event, at)
                }
                MobEvent::LevelParticles {
                    kind,
                    at,
                    spread,
                    speed,
                    count,
                } => {
                    if let Some(ty) = sunrise_level::particle_options::ParticleType::from_name(kind)
                    {
                        self.server_level_particles(
                            &sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                            at,
                            spread,
                            speed,
                            count,
                            lp,
                        );
                    }
                }
                MobEvent::ItemParticles {
                    item,
                    at,
                    spread,
                    speed,
                    count,
                } => {
                    self.server_level_particles(
                        &sunrise_sim::lan::server_effects::ServerParticle::item(
                            sunrise_items::items::ItemStack::new(item, 1),
                        ),
                        at,
                        spread,
                        speed,
                        count,
                        lp,
                    );
                }
                MobEvent::Sound(name, at, volume, pitch) => {
                    self.server_play_sound(&full_id(name), at, volume, pitch)
                }
                MobEvent::ProfessionWorkSound(name, at, volume, pitch) => {
                    self.server_play_sound(&name, at, volume, pitch)
                }
                MobEvent::LocalSound(..) => {}
                MobEvent::BoundSound {
                    mob,
                    sound,
                    source,
                    at,
                    volume,
                    pitch,
                } => {
                    let name = full_id(sound);
                    let sound = LevelSound::new(&name, at, volume, pitch).in_source(source);
                    self.play_bound_sound(sound, mob, None);
                }
                MobEvent::LevelEventSound {
                    sound,
                    at,
                    volume,
                    spread,
                } => {
                    // WitherBoss.customServerAiStep: the spawn roar is global
                    // level event 1023 at the block position.
                    if sound == "entity.wither.spawn" {
                        let pos = at.map(|v| v.floor() as i32);
                        self.global_level_event(lp, 1023, pos, 0);
                    } else {
                        // The client's own level random: nothing drawn from the server's.
                        let mut r = sunrise_level::random_source::seeded_client(
                            self.level_data.game_time.wrapping_mul(341_873_128_712),
                        );
                        let pitch = (r.next_float() - r.next_float()) * spread + 1.0;
                        self.server_play_sound(&full_id(sound), at, volume, pitch)
                    }
                }
                MobEvent::SoundId(name, at, volume, pitch) => {
                    self.server_play_sound(&name, at, volume, pitch)
                }
                MobEvent::ConsumeSound(sound, at) => {
                    self.queue_consume_sound(lp, &sound, at, SoundSource::Neutral);
                }
                MobEvent::GameEvent {
                    event, at, source, ..
                } if event == "minecraft:flap"
                    && self.mob_object(lp, source).is_some_and(|m| {
                        matches!(m.species(), Species::Chicken | Species::Parrot)
                    }) =>
                {
                    let ctx = self.who_context(lp, Some(Who::Mob(source)), None);
                    self.post_game_event(lp, event, at, ctx);
                }
                // A mob's own `gameEvent(..)` calls: Armadillo.rollUp/rollOut's ENTITY_ACTION,
                // PRIME_FUSE, EAT, a fox's DRINK, the shulker's lid, an evoker's vexes
                // (ENTITY_PLACE), TELEPORT, EQUIP/UNEQUIP, updateFallFlying's ELYTRA_GLIDE.
                MobEvent::GameEvent {
                    event, at, source, ..
                } if matches!(
                    event,
                    "minecraft:entity_action"
                        | "minecraft:prime_fuse"
                        | "minecraft:eat"
                        | "minecraft:drink"
                        | "minecraft:container_open"
                        | "minecraft:container_close"
                        | "minecraft:entity_place"
                        | "minecraft:teleport"
                        | "minecraft:equip"
                        | "minecraft:unequip"
                        | "minecraft:elytra_glide"
                ) =>
                {
                    let ctx = self.who_context(lp, Some(Who::Mob(source)), None);
                    self.post_game_event(lp, event, at, ctx);
                }
                MobEvent::GameEvent {
                    event: event @ ("minecraft:block_place" | "minecraft:block_destroy"),
                    at,
                    source,
                    state,
                } => {
                    let ctx = self.who_context(lp, Some(Who::Mob(source)), Some(state));
                    self.post_game_event(lp, event, at, ctx);
                }
                // `FarmlandBlock.turnToBaseBlock` and `TurtleEggBlock.decreaseEggs`:
                // the landing's own block change posts its game event, from the
                // mob that landed (`Context.of(entity, state)`) unless the block
                // destroyed itself under it (`Context.of(state)`).
                MobEvent::LandingGameEvent {
                    event,
                    at,
                    source,
                    state,
                } => {
                    let who = source.map(Who::Mob);
                    self.post_block_game_event(lp, event, at, who, Some(state));
                }
                // The sculk layer tracks steps and bee/bat flaps itself
                // (`entity_motion_events`, `tick_mob_sculk_events`). Birds
                // above use their movement's flyDist/nextFlap threshold.
                MobEvent::GameEvent { .. } => {}
                MobEvent::WeaponAttack(hit) => {
                    lp.pl.combat.0.hit_landed = self.mob_weapon_attack(lp, hit);
                }
                MobEvent::AttackPlayer(amount, from, attacker) => {
                    lp.pl.combat.0.hit_landed =
                        self.mob_hits_player(lp, amount, from, "minecraft:mob_attack");
                    if lp.pl.combat.0.hit_landed
                        && let Some(attacker) = attacker
                    {
                        self.remember_mob_target(
                            lp,
                            attacker,
                            lp.common.pl.player.as_ref().map(|p| p.entity_id as u32),
                        );
                    }
                }
                // Bee.doHurtTarget: a sting that hurt leaves the stinger in the
                // body, then the poison; the bee's own stinger, calm-down and
                // sound follow only then too.
                MobEvent::Sting {
                    target,
                    amount,
                    poison_ticks,
                    source,
                } => self.sting(lp, target, amount, poison_ticks, source),
                MobEvent::AttackPlayerWithEffect {
                    attacker,
                    amount,
                    from,
                    effect,
                    ticks,
                    amplifier,
                } => {
                    lp.pl.combat.0.hit_landed =
                        self.mob_hits_player(lp, amount, from, "minecraft:mob_attack");
                    if lp.pl.combat.0.hit_landed {
                        self.remember_mob_target(
                            lp,
                            attacker,
                            lp.common.pl.player.as_ref().map(|p| p.entity_id as u32),
                        );
                        self.give_player_effect(lp, effect, ticks, amplifier);
                    }
                }
                MobEvent::DamagePlayer {
                    amount,
                    from,
                    kind,
                    wielder: _,
                } => {
                    let hurt = self.mob_hits_player(lp, amount, from, kind);
                    if kind == "minecraft:spear" {
                        lp.pl.combat.0.hit_landed = hurt;
                    }
                }
                MobEvent::ElderCurse { at, silent } => self.elder_curse(lp, at, silent),
                MobEvent::SetVelocity { target, velocity } => {
                    let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
                    match target {
                        Who::Player => {
                            if let Some(p) = lp.common.pl.player.as_mut() {
                                p.velocity = v;
                            }
                        }
                        Who::Mob(id) => {
                            if let Some(key) = self.mob_key_by_id(lp, id) {
                                self.edit_mob_velocity(lp, key, |_| v);
                            }
                        }
                    }
                }
                MobEvent::RemoveKilled { target } => {
                    // The bite that killed it ran `LivingEntity.die` (loot, such
                    // as a magma cube's froglight, and experience) before
                    // `eatEntity` removes it: a removed mob never reaches the
                    // next tick's deaths, so it dies here first.
                    if let Some((key, m, base, synced)) = self
                        .mob_and_base(lp, target)
                        .filter(|(key, _, base)| {
                            !base.is_removed()
                                && mob_synced_ref(&lp.common.lv.store, *key)
                                    .is_some_and(|s| !s.alive())
                        })
                        .and_then(|(key, m, base)| {
                            let synced = lend_mob_synced(&lp.common.lv.store, key)?;
                            Some((key, m.clone(), *base, synced))
                        })
                    {
                        if self.latch_entity_died(lp, key) {
                            self.mob_die(lp, &m, &base, synced.read());
                        }
                        self.remove_mob_now(lp, target, false);
                    }
                }
                MobEvent::Push { target, velocity } => {
                    let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
                    match target {
                        Who::Player => {
                            if let Some(p) = lp.common.pl.player.as_mut() {
                                p.velocity = p.velocity.add_vector(v);
                            }
                        }
                        Who::Mob(id) => {
                            if let Some(key) = self.mob_key_by_id(lp, id) {
                                self.edit_mob_velocity(lp, key, |old| old.add_vector(v));
                            }
                        }
                    }
                }
                MobEvent::PushJoined { id, key, velocity } => {
                    if self.mob_key_by_id(lp, id) == Some(key)
                        && lp.common.lv.bodies.mobs.contains(key)
                    {
                        self.edit_server(lp).request_sync(key, SyncBits::NEEDS);
                        let push = Vec3::new(velocity[0], velocity[1], velocity[2]);
                        self.edit_mob_velocity(lp, key, |old| old.add_vector(push));
                    }
                }
                MobEvent::Knockback {
                    target,
                    power,
                    x,
                    z,
                    source,
                    apply_blocking,
                } => {
                    self.mob_event_knockback(lp, target, power, [x, z], source, apply_blocking);
                }
                MobEvent::LidPush {
                    shulker,
                    area,
                    delta,
                } => self.server_shulker_lid_push(lp, shulker, area, delta),
                MobEvent::Wololo { mob } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        // DyeColor.RED.
                        m.extra.color = 14;
                    }
                }
                MobEvent::Fangs {
                    at,
                    yaw,
                    delay,
                    owner,
                } => self.add_fangs(lp, at, yaw, delay, owner),
                MobEvent::Shoot(..) => {}
                MobEvent::ExplosionSource {
                    mob,
                    charged,
                    name,
                    in_water,
                    kind,
                } => {
                    lp.pl.combat.0.explosion_source = Some(mob);
                    lp.pl.combat.0.explosion_in_water = in_water;
                    // The creeper causes the blast's damage, but it is out of
                    // the mob list already: its name comes with the event.
                    lp.pl.combat.0.exploded.push((mob, name));
                    lp.pl.combat.0.exploded_kinds.push((mob, kind));
                    if charged {
                        lp.pl.combat.0.charged_exploders.push(mob);
                    }
                }
                MobEvent::LingeringCloud { at, effects } => {
                    self.spawn_creeper_cloud(lp, at, effects);
                }
                MobEvent::Explode(at, radius, species, silent) => {
                    // The exploding mob causes the damage (Creeper.explodeCreeper).
                    let noted = lp.pl.combat.0.explosion_source.is_some();
                    let source_mob = lp.pl.combat.0.explosion_source.or_else(|| {
                        let lv = &lp.common.lv;
                        lv.bodies
                            .mobs
                            .iter()
                            .filter_map(|(key, _)| lv.store.base(key))
                            .find(|base| {
                                let p = base.position();
                                (p.x - at[0]).powi(2) + (p.z - at[2]).powi(2) < 1.0
                            })
                            .map(|base| base.id.get())
                    });
                    lp.pl.combat.0.explosion_source = source_mob;
                    lp.pl.combat.0.explosion_source_named = noted;
                    let portal_proof = species == Species::SulfurCube
                        && source_mob.is_some_and(|id| {
                            lp.lv
                                .portal_states
                                .entities
                                .get(&id)
                                .is_some_and(|p| p.cooldown > 0)
                        });
                    lp.pl.combat.0.explosion_cause = match species {
                        Species::Creeper => Some("minecraft:creeper"),
                        Species::Wither => Some("minecraft:wither"),
                        Species::SulfurCube => Some("minecraft:sulfur_cube"),
                        _ => None,
                    }
                    .map(|kind| sunrise_sim::advancements::EntityView {
                        kind: kind.into(),
                        position: at,
                        ..Default::default()
                    });
                    // Only a creeper or a wither empties the hives it blows up.
                    // The creeper is already gone from the list, so the event
                    // carries its kind. A sulfur cube's blast is TNT's.
                    let mut source =
                        super::explosion::ExplosionSource::default().with_silence(silent);
                    if let Some(id) = source_mob {
                        source = source.with_damage_direct(
                            id,
                            None,
                            sunrise_sim::health::DirectEntity::Living,
                        );
                    }
                    if let Some(id) = source_mob
                        && matches!(species, Species::Creeper | Species::Wither)
                    {
                        let kind = match species {
                            Species::Creeper => "minecraft:creeper",
                            _ => "minecraft:wither",
                        };
                        source =
                            source.with_entity(id, kind, sunrise_sim::health::DirectEntity::Living);
                    }
                    let result = match species {
                        Species::Creeper | Species::Wither => self
                            .with_hive_emptying_blast(lp, |g, lp| {
                                g.explode(lp, source_mob, at, radius, source)
                            }),
                        Species::SulfurCube => self.explode_sulfur_cube(
                            lp,
                            source_mob,
                            at,
                            radius,
                            source.with_portal_proof(portal_proof),
                        ),
                        _ => self.explode(lp, source_mob, at, radius, source),
                    };
                    lp.pl.combat.0.explosion_source = None;
                    lp.pl.combat.0.explosion_source_named = false;
                    lp.pl.combat.0.explosion_in_water = false;
                    lp.pl.combat.0.explosion_cause = None;
                    result?
                }
                MobEvent::AttackMob {
                    target,
                    amount,
                    source,
                    remember_target,
                } => {
                    lp.pl.combat.0.hit_landed = self.mob_attacks_mob(lp, target, amount, source);
                    if remember_target
                        && lp.pl.combat.0.hit_landed
                        && let Some(Who::Mob(attacker)) = source.attacker
                    {
                        self.remember_mob_target(lp, attacker, Some(target));
                    }
                }
                MobEvent::DamageMob {
                    target,
                    amount,
                    source,
                } => {
                    self.mob_hits_mob(lp, target, amount, source);
                }
                MobEvent::ContactDamageMob {
                    target,
                    amount,
                    kind,
                    attacker,
                } => {
                    let mut source = Damage::of(Self::damage_kind(
                        &self.common.health_resources.damage,
                        kind,
                    ));
                    if let Some((cube, from)) = attacker {
                        source.attacker = Some(Who::Mob(cube));
                        source.from = Some(from);
                    }
                    self.mob_hits_mob(lp, target, amount, source);
                }
                MobEvent::AttackMobWithEffect {
                    target,
                    amount,
                    source,
                    effect,
                    ticks,
                    amplifier,
                } => {
                    // CaveSpider, Husk and WitherSkeleton.doHurtTarget: the
                    // effect sits inside the branch where the hit landed, and
                    // `LivingEntity.addEffect` takes a mob as well as a player.
                    let attacker = source.attacker;
                    lp.pl.combat.0.hit_landed = self.mob_attacks_mob(lp, target, amount, source);
                    if lp.pl.combat.0.hit_landed {
                        if let Some(Who::Mob(attacker)) = attacker {
                            self.remember_mob_target(lp, attacker, Some(target));
                        }
                        if let Some(def) = sunrise_level::brewing::effect(effect) {
                            let effect_source = match attacker {
                                Some(Who::Mob(id)) => self.entity(lp, id),
                                Some(Who::Player) => lp
                                    .common
                                    .pl
                                    .player
                                    .as_ref()
                                    .and_then(|p| self.entity(lp, p.entity_id as u32)),
                                None => None,
                            };
                            self.add_mob_effect(
                                lp,
                                target,
                                sunrise_level::effects::EffectInstance::from_def(
                                    def, ticks, amplifier,
                                ),
                                effect_source,
                            );
                        }
                    }
                }
                MobEvent::CubeHurtPlayer { cube, amount, from } => {
                    // AbstractCubeMob.dealDamage: the attack sound (and its
                    // two pitch draws, made even for a silent cube, whose
                    // Entity.playSound is then skipped) only follows a hit
                    // that landed.
                    if self.hurt_player_from(
                        lp,
                        amount,
                        Some(from),
                        "minecraft:mob_attack",
                        KnownCause::Entity(cube),
                        false,
                    ) && let Some(key) = self.mob_key_by_id(lp, cube)
                        && let (Some(m), Some(base)) = (
                            lp.common.lv.bodies.mobs.get_mut(key),
                            lp.common.lv.store.base(key),
                        )
                    {
                        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
                        let at = m.center(base);
                        if !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.silent()) {
                            self.handle_mob_events(
                                lp,
                                vec![MobEvent::Sound(
                                    "entity.slime.attack",
                                    at.components(),
                                    1.0,
                                    pitch,
                                )],
                            )?;
                        }
                    }
                }
                MobEvent::CubeHurtMob {
                    cube,
                    target,
                    amount,
                    source,
                } => {
                    // AbstractCubeMob.dealDamage: the attack sound (and its
                    // two pitch draws, made even for a silent cube, whose
                    // Entity.playSound is then skipped) only follows a hit
                    // that landed.
                    if self.mob_hits_mob(lp, target, amount, source)
                        && let Some(key) = self.mob_key_by_id(lp, cube)
                        && let (Some(m), Some(base)) = (
                            lp.common.lv.bodies.mobs.get_mut(key),
                            lp.common.lv.store.base(key),
                        )
                    {
                        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
                        let at = m.center(base);
                        if !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.silent()) {
                            self.handle_mob_events(
                                lp,
                                vec![MobEvent::Sound(
                                    "entity.slime.attack",
                                    at.components(),
                                    1.0,
                                    pitch,
                                )],
                            )?;
                        }
                        self.mob_post_attack(
                            lp,
                            target,
                            source.attacker,
                            None,
                            Some(sunrise_sim::health::damage_type(source.kind, false)),
                        );
                    }
                }
                MobEvent::SonicBoom {
                    target,
                    attacker,
                    from,
                    direction,
                } => {
                    // SonicBoom: the push only follows a hit that landed, scaled
                    // by the target's KNOCKBACK_RESISTANCE.
                    let (hurt, resistance) = match target {
                        Who::Player => {
                            let hurt = self.mob_hits_player(lp, 10.0, from, "minecraft:sonic_boom");
                            let resistance = lp.common.pl.player.as_mut().map_or(0.0, |p| {
                                p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                            });
                            (hurt, resistance)
                        }
                        Who::Mob(id) => {
                            let source = Damage {
                                kind: DamageKind::SonicBoom,
                                attacker: Some(Who::Mob(attacker)),
                                from: Some(from),
                                direct_on_fire: false,
                                attacker_species: Some(sunrise_sim::mobs::species::vanilla_id(
                                    Species::Warden,
                                )),
                                direct: None,
                            };
                            let hurt = self.mob_hits_mob(lp, id, 10.0, source);
                            let resistance = self
                                .mob_object(lp, id)
                                .map_or(0.0, Mob::knockback_resistance);
                            (hurt, resistance)
                        }
                    };
                    if hurt {
                        let horizontal = 2.5 * (1.0 - resistance);
                        let vertical = 0.5 * (1.0 - resistance);
                        let velocity = [
                            direction[0] * horizontal,
                            direction[1] * vertical,
                            direction[2] * horizontal,
                        ];
                        self.handle_mob_events(lp, vec![MobEvent::Push { target, velocity }])?;
                    }
                }
                MobEvent::FinishAdmiring { mob } => self.finish_admiring(lp, mob),
                MobEvent::Hiss { mob } => {
                    if let Some((key, m, base)) = self.mob_and_base(lp, mob)
                        && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
                    {
                        let at = m.center(base);
                        let sound = sunrise_sim::mobs::ai::cat_sound(
                            m,
                            synced,
                            Some(self.world_variants()),
                            "hiss",
                        )
                        .map(|s| full_id(s).into_owned());
                        if let Some(sound) = sound {
                            self.server_play_sound(&sound, at.components(), 1.0, 1.0);
                        }
                    }
                }
                MobEvent::StabMemory {
                    attacker,
                    target,
                    contact,
                    attempted_damage,
                    otherwise_affected,
                } => {
                    if (otherwise_affected || (attempted_damage && lp.pl.combat.0.hit_landed))
                        && self
                            .common
                            .latest_stab_contact(&mut lp.common, attacker, contact)
                    {
                        let target = match target {
                            Who::Player => lp.common.pl.player.as_ref().map(|p| p.entity_id as u32),
                            Who::Mob(id) => Some(id),
                        };
                        self.remember_mob_target(lp, attacker, target);
                    }
                }
                MobEvent::Tamed { .. }
                | MobEvent::Buck { .. }
                | MobEvent::StabDismount { .. }
                | MobEvent::EjectPassengers { .. }
                | MobEvent::StopRiding { .. } => self.mount_event(lp, &e),
                MobEvent::IronGolemHit {
                    target,
                    amount,
                    source,
                } => {
                    // IronGolem.doHurtTarget: the toss only follows a hit that
                    // landed, scaled by the target's KNOCKBACK_RESISTANCE.
                    let hurt = match target {
                        Who::Player => {
                            let from = source.from.unwrap_or_default();
                            self.mob_hits_player(lp, amount, from, "minecraft:mob_attack")
                        }
                        Who::Mob(id) => self.mob_hits_mob(lp, id, amount, source),
                    };
                    if self.server.fake_action.0.acting() {
                        lp.pl.combat.0.hit_landed = hurt;
                    }
                    if hurt {
                        let resistance = match target {
                            Who::Player => lp.common.pl.player.as_mut().map_or(0.0, |p| {
                                p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                            }),
                            Who::Mob(id) => self
                                .mob_object(lp, id)
                                .map_or(0.0, Mob::knockback_resistance),
                        };
                        let up = f64::from(0.4f32) * (1.0 - resistance).max(0.0);
                        match target {
                            Who::Player => {
                                if let Some(p) = lp.common.pl.player.as_mut() {
                                    p.velocity.y += up;
                                }
                            }
                            Who::Mob(id) => {
                                if let Some(key) = self.mob_key_by_id(lp, id) {
                                    self.edit_mob_velocity(lp, key, |v| {
                                        Vec3::new(v.x, v.y + up, v.z)
                                    });
                                }
                            }
                        }
                        if let Who::Mob(id) = target {
                            self.mob_post_attack(
                                lp,
                                id,
                                source.attacker,
                                None,
                                Some("minecraft:mob_attack"),
                            );
                        }
                    }
                }
                MobEvent::Bonemeal { mob, pos } => {
                    self.villager_bonemeal(lp, mob, BlockPos::new(pos[0], pos[1], pos[2]));
                }
                MobEvent::RingBell { bell } => {
                    let pos = BlockPos::new(bell[0], bell[1], bell[2]);
                    let rang = self.with_level(lp, |b, level, ticks| {
                        b.bell_attempt_to_ring(level, ticks, pos)
                    });
                    if rang {
                        let _ = self.server_process_level_events(lp);
                    }
                }
                MobEvent::ChestOpen { chest, open, mob } => {
                    self.golem_chest_open(lp, chest, open, mob)
                }
                MobEvent::ChestSlot { chest, slot, stack } => {
                    self.golem_chest_slot(lp, chest, slot, stack)
                }
                MobEvent::BecomeStatue { mob } => self.golem_become_statue(lp, mob),
                MobEvent::EnterHive { mob, hive } => self.bee_enter_hive(lp, mob, hive),
                MobEvent::ParrotToShoulder { mob } => self.parrot_to_shoulder(lp, mob),
                MobEvent::Infested { at, velocities } => self.spawn_infested(lp, at, velocities),
                MobEvent::Gift { target, item } => self.receive_gift(lp, target, item),
                MobEvent::HurtSelf { mob, kind, amount } => {
                    if let Some(key) = self.mob_key_by_id(lp, mob) {
                        let plan = self.prepare_knockback_credit(
                            lp,
                            mob as i32,
                            None,
                            lp.pl.combat.0.attack(),
                        );
                        self.journal_living(lp, key);
                        let hit_dim = lp.common.lv.dim();
                        if let Some(mut base) = lp.common.lv.store.base(key).copied()
                            && let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
                            && let Some(victim) = lp.common.lv.bodies.mobs.get_mut(key)
                        {
                            let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                            victim.damage(
                                &mut base,
                                &mut synced,
                                crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                                    self,
                                    lp.pl.combat.0.attack(),
                                    &mut credit,
                                    None
                                ),
                                amount,
                                sunrise_sim::mobs::Damage::of(kind),
                            );
                            drop(credit);
                            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                            self.finish_mob_damage_at(lp, key);
                        }
                    }
                }
                MobEvent::SetTarget { mob, target } => {
                    let player = self
                        .mob_key_by_id(lp, mob)
                        .and_then(|key| self.selected_mob_player_conn(lp, key))
                        .or(self.server.players.actor_conn());
                    self.set_event_ai_target(lp, mob, Some(target), player);
                }
                MobEvent::PiglinAlertTarget(alert) => self.piglin_alert_target(lp, alert),
                MobEvent::HoglinAttackTarget {
                    mob,
                    target,
                    player,
                } => self.hoglin_attack_target(lp, mob, target, player),
                MobEvent::HuntHoglin { mob, target, ticks } => {
                    let mut acquire = false;
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        m.extra.ints[0] = ticks;
                        acquire = m.ai.target.is_none();
                    }
                    if acquire {
                        let player = self
                            .mob_key_by_id(lp, mob)
                            .and_then(|key| self.selected_mob_player_conn(lp, key))
                            .or(self.server.players.actor_conn());
                        self.set_event_ai_target(lp, mob, Some(Who::Mob(target)), player);
                    }
                }
                MobEvent::Projectile {
                    projectile,
                    velocity,
                    own,
                } => self.launch_mob_projectile(lp, *projectile, velocity, own),
                MobEvent::BowShot {
                    mob,
                    weapon,
                    arrow,
                    velocity,
                    own,
                } => {
                    let mut arrow = self.mob_bow_ammo(lp, mob, &weapon, *arrow);
                    if let Some(state) = arrow.arrow.as_mut() {
                        state.fired_from_weapon = Some(weapon);
                        arrow.bonus.damage = 0.0;
                    }
                    self.launch_mob_projectile(lp, arrow, velocity, own);
                }
                MobEvent::Trident {
                    stack,
                    owner,
                    at,
                    aim,
                    power,
                    uncertainty,
                    mut own,
                } => {
                    let (mut base, mut trident) = self.new_trident(lp, at, stack, &mut own);
                    let mut velocity = Vec3::ZERO;
                    trident.shoot(&mut velocity, &mut own.random, aim, power, uncertainty);
                    let owner_uuid = match owner {
                        Who::Mob(id) => self.mob_uuid(lp, id),
                        Who::Player => self.acting_player_uuid(lp),
                    };
                    trident.set_owner_uuid(Some(owner_uuid));
                    base.velocity = velocity;
                    base.yaw = trident.yaw;
                    base.pitch = trident.pitch;
                    if let Some(key) = self.spawn_trident(lp, base, trident, own.random) {
                        self.lan_add_joined(lp, key);
                    }
                }
                MobEvent::CrossbowShot {
                    ammo,
                    arrow,
                    velocity,
                    own,
                } => {
                    if &*ammo.item == "minecraft:firework_rocket" {
                        // `CrossbowItem.createProjectile`: a rocket, from 0.15 under the eyes.
                        let mut at = arrow.previous;
                        at.y -= f64::from(0.15f32) - 0.1;
                        // A firework draws its own entity random and UUID, discarding the arrow `own`.
                        self.launch_angled_rocket(lp, at, &ammo, arrow.owner, |_| velocity);
                    } else {
                        let arrow = Self::arrow_from_ammo(&ammo, *arrow);
                        self.launch_mob_projectile(lp, arrow, velocity, own);
                    }
                }
                MobEvent::CrossbowLoad {
                    mob,
                    weapon,
                    at,
                    pitch,
                } => {
                    if self.mob_crossbow_ammo(lp, mob, &weapon) {
                        self.server_play_sound(
                            "minecraft:item.crossbow.loading_end",
                            at,
                            1.0,
                            pitch,
                        );
                    }
                }
                MobEvent::Spawn { mob, synced, at } => {
                    let id = commit_next_entity_id(&mut self.server.next_entity);
                    if let Some(NewMob {
                        base, cold, mob, ..
                    }) = Self::unadmitted_mob(id, sunrise_sim::save::random_uuid(), at, *mob)
                    {
                        let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
                        if self.announce_fresh_join(lp, key, id) {
                            self.lan_add_joined(lp, key);
                        }
                    }
                }
                MobEvent::SpawnKind { kind, at, setup } => {
                    let site = if setup.skip_finalize {
                        SpawnSite::Raw
                    } else {
                        SpawnSite::Finalizing(sunrise_sim::mobs::spawn_rules::Reason::MobSummoned)
                    };
                    if let Some(mob) =
                        self.create_mob_reason(lp, &kind, at, setup.persistent, site, None)
                        && let Some(joined) = self.insert_spawned_mob(lp, mob)
                    {
                        self.with_mob_turn(lp, joined.keys[0], |t| {
                            sunrise_gameplay_common::game::creatures::apply_setup(t, &setup);
                        });
                        self.lan_add_joined_batch(lp, &joined.keys);
                    }
                }
                MobEvent::Convert {
                    key,
                    from,
                    from_base,
                    from_synced,
                    kind,
                    params,
                    after,
                    before_travel,
                } => self.convert_event(
                    lp,
                    key,
                    &from,
                    &from_base,
                    &from_synced,
                    kind,
                    params,
                    after,
                    before_travel,
                ),
                MobEvent::ThrowItem {
                    mob,
                    stack,
                    at,
                    motion,
                    pickup_delay,
                } => {
                    // `thrownItem.setThrower(the mob)`.
                    self.spawn_item(lp, stack, at, motion, pickup_delay);
                    let thrower = self.mob_uuid(lp, mob);
                    if let Some(thrown) = self.just_spawned_item(lp) {
                        thrown.thrower = Some(thrower);
                    }
                }
                MobEvent::DropStack { mob, stack, at } => {
                    self.native_entity_drop_item(lp, mob, &stack.item, stack.count as i32, at);
                    self.spawn_item_own(lp, stack, at, 10);
                }
                MobEvent::DropInventory { mob, at } => {
                    let stacks = self
                        .mob_object_mut(lp, mob)
                        .map(|m| std::mem::take(&mut m.extra.inventory))
                        .unwrap_or_default();
                    for stack in stacks.into_iter().filter(|stack| stack.count > 0) {
                        self.native_entity_drop_item(lp, mob, &stack.item, stack.count as i32, at);
                        self.spawn_item_own(lp, stack, at, 10);
                    }
                }
                MobEvent::DropItem {
                    mob,
                    item,
                    count,
                    at,
                } => {
                    self.native_entity_drop_item(lp, mob, &item, count as i32, at);
                    // The ItemEntity constructor's motion, from the entity's
                    // own random (not the level's), so spawnAtLocation drops
                    // (a fox's berries, a panda's held food, a goat's horn)
                    // land apart.
                    self.spawn_item_own(
                        lp,
                        ItemStack {
                            item,
                            count,
                            damage: 0,
                            extra: None,
                        },
                        at,
                        10,
                    );
                }
                MobEvent::DropGoatHorn {
                    mob,
                    screaming,
                    at,
                    motion,
                } => {
                    let instrument =
                        sunrise_sim::mobs::goat::create_horn(self.mob_uuid(lp, mob), screaming);
                    let mut horn = ItemStack::new("minecraft:goat_horn", 1);
                    horn.data_mut().set_other(
                        "minecraft:instrument",
                        Some(sunrise_core::nbt::Tag::String(instrument.into())),
                    );
                    // Goat.dropHorn's ItemEntity constructor leaves pickupDelay at
                    // 0 (no setDefaultPickUpDelay).
                    self.spawn_item(lp, horn, at, motion, 0);
                }
                MobEvent::DropGift { table, at } => {
                    let stacks = self
                        .roll_table_at(lp, table, Some(at), None, None, 0.0)
                        .unwrap_or_default();
                    for stack in stacks {
                        // The ItemEntity constructor's motion, from the
                        // entity's own random (not the level's).
                        self.spawn_item_own(lp, stack, at, 10);
                    }
                }
                // `Level.setBlockAndUpdate`: neighbour and shape updates, so a crop
                // above trampled farmland breaks and drops.
                MobEvent::SetBlock { pos, state } => self.level_set(lp, pos, state)?,
                MobEvent::EndermanPlaceBlock {
                    mob,
                    pos,
                    carried,
                    occupants,
                } => {
                    self.enderman_place_block(lp, mob, pos, carried, &occupants)?;
                }
                MobEvent::PlaceBlock { mob, pos, state } => {
                    self.mob_place_block(lp, mob, pos, state)?
                }
                MobEvent::CropRaided {
                    pos,
                    state,
                    old,
                    mob,
                } => {
                    self.level_set_with_flags(
                        lp,
                        pos,
                        state,
                        sunrise_world::level::flags::UPDATE_CLIENTS,
                    )?;
                    if let Some(old) = old {
                        self.post_block_game_event(
                            lp,
                            "minecraft:block_change",
                            pos,
                            Some(Who::Mob(mob)),
                            None,
                        );
                        self.server_level_event_at(lp, 2001, pos, old.0 as i32);
                    }
                }
                MobEvent::CrackTurtleEgg { pos } => self.crack_turtle_egg(lp, pos)?,
                MobEvent::BedOccupied { pos, occupied } => self.set_bed_occupied(lp, pos, occupied),
                MobEvent::SetDoorOpen { pos, open } => {
                    let pos = BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(lp, |b, level, ticks| {
                        b.set_door_open(level, ticks, pos, open)
                    });
                    self.server_process_level_events(lp)?;
                }
                MobEvent::TakeBlock { mob, pos, state } => {
                    // The block must still be the one the enderman picked.
                    if lp.common.lv.world.block(pos[0], pos[1], pos[2]) == state
                        && self.mob_may_destroy(lp, mob, pos)
                    {
                        let air = lp.common.lv.world.air;
                        self.level_set(lp, pos, air)?;
                    } else if let Some(key) = self.mob_key_by_id(lp, mob) {
                        self.with_mob_synced(lp, key, |w| {
                            if let Some(species) = w.species_mut() {
                                species.set_carried(None);
                            }
                        });
                    }
                }
                MobEvent::IfBroke {
                    mob,
                    effects,
                    otherwise,
                } => {
                    let follow = if pending.actions_mut().active_broke_mut().contains(&mob) {
                        effects
                    } else {
                        otherwise
                    };
                    pending.actions_mut().push_nested(mob, follow);
                }
                MobEvent::Jump { mob } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        m.ai.jumping = true;
                    }
                }
                MobEvent::BreakDoor { mob, pos } => {
                    if !self.mob_may_destroy(lp, mob, pos) {
                        continue;
                    }
                    // BreakDoorGoal.tick: removeBlock, then level events 1021
                    // and 2001 with the state that is there now.
                    let kind = self
                        .mob_object(lp, mob)
                        .map(sunrise_gameplay_common::game::native_hooks::mob_kind)
                        .unwrap_or_default();
                    let air = lp.common.lv.world.air;
                    let at = BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(lp, |b, level, ticks| b.set_block(level, ticks, at, air, 3));
                    self.server_process_level_events(lp)?;
                    self.server_level_event_at(lp, 1021, pos, 0);
                    let left = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    self.server_level_event_at(lp, 2001, pos, left.0 as i32);
                    self.native_entity_break_door(lp, mob, &kind, pos);
                }
                MobEvent::DestroyProgress { mob, pos, progress } => {
                    self.server_destroy_block_progress(lp, mob as i32, pos, progress);
                }
                MobEvent::LevelEvent { id, pos, data } => {
                    self.server_level_event_at(lp, id, pos, data)
                }
                MobEvent::SetBlockName {
                    mob,
                    pos,
                    name,
                    effect,
                    flags,
                } => {
                    if effect {
                        // EatBlockGoal passes the block's default state constant
                        // (Blocks.GRASS_BLOCK.defaultBlockState()), not the live state
                        // (which could be snowy).
                        let old = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                        let state = self
                            .common
                            .pack
                            .assets
                            .registry
                            .default_state(&self.common.res.facts().get(old).name)
                            .unwrap_or(old);
                        self.server_level_event_at(lp, 2001, pos, state.0 as i32);
                    }
                    if let Some(state) = self.common.pack.assets.registry.default_state(name) {
                        let old_name = self
                            .common
                            .res
                            .facts()
                            .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
                            .name
                            .clone();
                        let mut cancel = false;
                        if let Some(mob) = mob
                            && let Some(kind) = self.mob_object(lp, mob).map(|m| m.kind.id.clone())
                        {
                            let from = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                            self.native_entity_change_block_pre(
                                lp,
                                crate::game::native_hooks::fire::EntityChangeBlockPreCall {
                                    player: None,
                                    entity: Some(mob),
                                    kind: &kind,
                                    pos,
                                    from,
                                    to: state,
                                    cancel: &mut cancel,
                                },
                            );
                        }
                        if !cancel {
                            self.level_set_with_flags(lp, pos, state, flags)?;
                            if let Some(mob) = mob
                                && let Some(m) = self.mob_object(lp, mob)
                            {
                                let kind = m.kind.id.clone();
                                self.native_entity_change_block(
                                    lp, mob, &kind, pos, &old_name, name,
                                );
                            }
                        }
                    }
                }
                MobEvent::Infest {
                    pos,
                    infested,
                    poof,
                } => {
                    let registry = &self.common.pack.assets.registry;
                    let old = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    if let Some(mut state) = registry.state(old).cloned() {
                        let (from, to) = if infested {
                            ("minecraft:", "minecraft:infested_")
                        } else {
                            ("minecraft:infested_", "minecraft:")
                        };
                        state.name = state.name.replacen(from, to, 1);
                        if let Ok(id) = registry.resolve(&state) {
                            self.level_set(lp, pos, id)?;
                        }
                    }
                    if let Some(mob) = poof {
                        self.mob_poof(lp, mob);
                    }
                }
                MobEvent::BreakBlock {
                    pos,
                    drop,
                    by,
                    breaker,
                } => {
                    if let Some(mob) = by {
                        if !self.mob_may_destroy(lp, mob, pos) {
                            continue;
                        }
                        pending.actions_mut().active_broke_mut().push(mob);
                    }
                    let old = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    // Block.spawnDestroyParticles: fire breaks leave nothing.
                    if !self.common.res.facts().get(old).has_class("BaseFireBlock") {
                        self.server_level_event_at(lp, 2001, pos, old.0 as i32);
                    }
                    if drop {
                        let entity = by.or(breaker);
                        let key = (pos[0], pos[1], pos[2]);
                        // Level.destroyBlock binds its original subject before the roll.
                        // A writable loot listener can replace it before BlockDrops runs.
                        let data = if self.native_authoritative()
                            && mod_api::__private::listened(mod_api::HookId::BlockDrops)
                        {
                            match lp.common.lv.world.block_entities.get(&key) {
                                Some(row)
                                    if mod_api::__private::listened(mod_api::HookId::LootDrops) =>
                                {
                                    self.saved_block_entity_data(lp,
                                        key,
                                        row,
                                        &self.common.res.facts().get(old).name,
                                    )
                                }
                                Some(_) => None,
                                None => sunrise_gameplay_common::game::spill_common::saved_entity(&lp.common.lv.world, pos)
                                    .and_then(
                                        sunrise_gameplay_common::game::spill_common::packed_block_entity_payload,
                                    ),
                            }
                        } else {
                            None
                        };
                        let block_entity =
                            sunrise_gameplay_common::game::spill_common::BlockDropEntity::at(
                                &lp.common.lv.world,
                                key,
                                data.as_ref(),
                            );
                        let mut drops =
                            self.roll_block_loot(lp, pos, old, entity, Default::default());
                        self.native_block_loot(lp, pos, old, None, None, None, &mut drops);
                        let dropped =
                            self.entity_block_dropped(lp, pos, old, entity, block_entity, drops);
                        let canceled = dropped.canceled;
                        self.spawn_block_drops(lp, pos, dropped);
                        // InfestedBlock.spawnAfterBreak runs after the drops,
                        // unless BlockDropsEvent canceled it.
                        if !canceled
                            && self
                                .common
                                .res
                                .facts()
                                .get(old)
                                .name
                                .starts_with("minecraft:infested_")
                            && self
                                .common
                                .ui
                                .rules
                                .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
                        {
                            let at = [
                                f64::from(pos[0]) + 0.5,
                                f64::from(pos[1]),
                                f64::from(pos[2]) + 0.5,
                            ];
                            if let Some(id) = self.spawn_mob(
                                lp,
                                "minecraft:silverfish",
                                at,
                                false,
                                SpawnSite::Plain,
                            ) {
                                self.mob_poof(lp, id);
                            }
                        }
                    }
                    // Level.destroyBlock: setBlock(fluidState.createLegacyBlock(), 3),
                    // so water stays water and a waterlogged block leaves its water.
                    let b = self.common.res.behaviours();
                    let left = b.legacy_block(b.fluid(old));
                    if left != old {
                        self.level_set(lp, pos, left)?;
                    }
                }
                MobEvent::Particles { kind, at, count } => {
                    // Mob particle bursts (hearts, smoke, splashes) around a point.
                    if let Some(ty) = sunrise_level::particle_options::ParticleType::from_name(kind)
                    {
                        if ty == sunrise_level::particle_options::ParticleType::SonicBoom {
                            self.lan_sonic_boom(
                                &sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                                at,
                                lp,
                            );
                        }
                        // Count 0: one particle exactly there, at rest.
                        if count == 0
                            && ty != sunrise_level::particle_options::ParticleType::SonicBoom
                        {
                            self.server_particle_at(
                                lp,
                                sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                                at,
                                [0.0; 3],
                            );
                        }
                        for _ in 0..count {
                            let r = lp.common.lv.world.random.get_mut();
                            let p = [
                                at[0] + (f64::from(r.next_float()) - 0.5),
                                at[1] + (f64::from(r.next_float()) - 0.5) * 0.5,
                                at[2] + (f64::from(r.next_float()) - 0.5),
                            ];
                            let v = [
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                            ];
                            self.server_particle_at(
                                lp,
                                sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                                p,
                                v,
                            );
                        }
                    }
                }
                MobEvent::AroundSelf {
                    mob, event, feet, ..
                } => {
                    self.lan_entity_event(lp, mob as i32, event, feet);
                }
                MobEvent::ParticleAt { kind, at, velocity } => {
                    if let Some(ty) = sunrise_level::particle_options::ParticleType::from_name(kind)
                    {
                        self.server_particle_at(
                            lp,
                            sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                            at,
                            velocity,
                        );
                    }
                }
                MobEvent::ParticleColored {
                    at,
                    color: [r, g, b],
                } => {
                    self.server_particle_at(
                        lp,
                        sunrise_sim::lan::server_effects::ServerParticle::colored(
                            sunrise_level::particle_options::ParticleType::EntityEffect,
                            [r, g, b, 1.0],
                        ),
                        at,
                        [0.0; 3],
                    );
                }
                MobEvent::Experience { at, amount } => self.add_orb(lp, at, amount),
                MobEvent::AxolotlSupportPlayer { mob } => {
                    let previous = lp
                        .common
                        .pl
                        .potion_effects
                        .get("regeneration")
                        .map_or(0, |e| e.duration);
                    if (0..=2399).contains(&previous) {
                        lp.common.pl.potion_effects.add(
                            sunrise_level::effects::EffectInstance::new(
                                "regeneration",
                                (previous + 100).min(2400),
                                0,
                            ),
                        );
                    }
                    lp.common
                        .pl
                        .potion_effects
                        .list
                        .retain(|e| e.id != "mining_fatigue");
                    let source = self
                        .mob_read_by_id(lp, mob)
                        .map(|r| self.mob_entity(lp, r.mob, r.base, r.synced));
                    self.trigger_effects_changed_by(lp, source);
                }
                MobEvent::DolphinTreasure { mob } => {
                    // ServerLevel.findNearestMapStructure(#dolphin_located, 50).
                    let Some(at) = self
                        .mob_and_base(lp, mob)
                        .map(|(_, _, base)| base.position().components().map(|v| v.floor() as i32))
                    else {
                        continue;
                    };
                    let names = self.structure_tag("minecraft:dolphin_located");
                    let found = lp
                        .common
                        .lv
                        .end
                        .locator()
                        .filter(|_| !names.is_empty())
                        .and_then(|t| t.locate(&names, at, 50));
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        m.extra.home = found.as_ref().map(|(_, p)| *p);
                    }
                    // DolphinSwimToTreasureGoal.start: entity event 38 once it has a treasure.
                    if found.is_some() {
                        self.mob_event_particles(lp, mob, 38);
                    }
                }
                MobEvent::EffectPlayer {
                    effect,
                    ticks,
                    amplifier,
                    ambient,
                } => {
                    self.give_mob_effect(lp, effect, ticks, amplifier, ambient);
                }
                MobEvent::EffectMob {
                    target,
                    effect,
                    ticks,
                    amplifier,
                } => {
                    if let Some(def) = sunrise_level::brewing::effect(effect) {
                        self.add_mob_effect(
                            lp,
                            target,
                            sunrise_level::effects::EffectInstance::from_def(def, ticks, amplifier),
                            None,
                        );
                    }
                }
                MobEvent::Ignite(target, seconds) => self.ignite(lp, target, seconds)?,
                MobEvent::ZombieIgnite(target, seconds) if lp.pl.combat.0.hit_landed => {
                    self.ignite(lp, target, seconds)?
                }
                MobEvent::ZombieIgnite(..) => {}
                event @ MobEvent::Breed { .. } => self.deliver_breed(lp, event, false),
                MobEvent::LockGaze { mob, partner } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        sunrise_sim::mobs::animal_brain::lock_gaze(m, partner);
                    }
                }
                MobEvent::BreedTarget { mob, partner } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        sunrise_sim::mobs::animal_brain::set_breed_partner(m, partner);
                    }
                }
                MobEvent::Retreat { mob, from, at } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        sunrise_sim::mobs::piglin::receive_retreat(m, from, at);
                    }
                }
                MobEvent::StartRiding { rider, vehicle } => {
                    if self.mob_goal_start_riding(lp, rider, vehicle) {
                        self.seat_mob(lp, rider);
                        self.break_leash(lp, rider, true, false);
                        // sendEventAndTriggers: the server players already on it.
                        self.server.started_riding.push(vehicle);
                        if self.server.lan.is_some() && self.server.players.actor_conn().is_none() {
                            for vehicle in std::mem::take(&mut self.server.started_riding) {
                                self.trigger_started_riding(lp, vehicle);
                            }
                        }
                    }
                }
                // The borrowed tick has already applied these fish events,
                // including settling each sting before the next event.
                MobEvent::StartFollowing { .. }
                | MobEvent::SchoolSize { .. }
                | MobEvent::PufferfishSting { .. } => {}
                MobEvent::LeashBreak { mob, drop, sound } => {
                    self.tick_break_leash(lp, mob, drop, sound)
                }
                MobEvent::NotifyLeashHolder { holder } => {
                    if let Some(m) = self.mob_object_mut(lp, holder) {
                        sunrise_sim::mobs::happy_ghast::notify_leash_holder(m);
                    }
                }
                MobEvent::Vibration {
                    from,
                    to,
                    ticks,
                    source,
                } => self.mob_vibration_particle(lp, source, from, to, ticks),
                MobEvent::DigParticles { .. } => {}
                MobEvent::BlockBreakEffect { pos, block } => {
                    // Turtle.aiStep broadcasts LevelEvent 2001, not the
                    // particles themselves: the event carries the particles and
                    // the sand's break sound, and reaches the clients the same
                    // way a broken block's does.
                    let state = lp.common.lv.world.block(block[0], block[1], block[2]);
                    self.server_level_event_at(lp, 2001, pos, state.0 as i32);
                }
                MobEvent::Darkness { at, radius } => self.apply_darkness(lp, at, radius),
                MobEvent::CreakingTearDown { center, spread } => {
                    self.creaking_tear_down(lp, center, spread)
                }
                MobEvent::CureZombieVillager { mob } => self.cure_zombie_villager(lp, mob),
                MobEvent::Reinforcements { mob, target } => {
                    self.call_reinforcements(lp, mob, target)
                }
                MobEvent::VillagerMeet { mob, other } => self.villager_meet(lp, mob, other),
                MobEvent::VillagerTrade { mob, player } => self.villager_traded_by(lp, mob, player),
                MobEvent::VillagerOffers { mob } => {
                    if let Some(key) = self.mob_key_by_id(lp, mob) {
                        self.ensure_offers(lp, key);
                    }
                }

                MobEvent::VillagerBirth {
                    parent,
                    partner,
                    child,
                } => self.villager_birth(lp, parent, partner, child),
                MobEvent::WorkAtComposter { mob, pos } => {
                    if let Some(key) = self.mob_key_by_id(lp, mob) {
                        self.villager_work_at_composter(lp, key, pos);
                    }
                }
                // The borrowed tick routes these directly to the open trading screen.
                MobEvent::VillagerRestockStep(_) => {}
                MobEvent::GolemCheck { mob, needed } => self.villager_golem_check(lp, mob, needed),
                MobEvent::Firework { at, color, flight } => {
                    self.villager_firework(lp, at, color, flight)
                }
                MobEvent::ThrowGift { table, from, to } => self.throw_gift(lp, &table, from, to),
                MobEvent::PatrolTarget { mob, target } => {
                    if let Some(m) = self.mob_object_mut(lp, mob) {
                        sunrise_sim::mobs::raider::set_patrol_target(m, target);
                    }
                }
                MobEvent::RaiderTarget {
                    mob,
                    target,
                    aggressive,
                } => {
                    let player = self
                        .mob_key_by_id(lp, mob)
                        .and_then(|key| self.selected_mob_player_conn(lp, key))
                        .or(self.server.players.actor_conn());
                    self.set_event_ai_target(lp, mob, Some(target), player);
                    if aggressive && let Some(key) = self.mob_key_by_id(lp, mob) {
                        self.with_mob_synced(lp, key, |w| w.set_aggressive(true));
                    }
                }
                MobEvent::PandaSneezed { mob } => self.panda_sneezed(lp, mob),
                MobEvent::FallToPassengers {
                    mob,
                    distance,
                    modifier,
                } => self.fall_to_passengers(lp, mob, distance, modifier),
                MobEvent::ShedScute { mob, at, pitch } => {
                    // The mob already checked `shouldDropLoot` (a baby, `mob_drops`).
                    let table = "minecraft:gameplay/armadillo_shed";
                    let drops = self.sequence_loot(lp, table, table, None);
                    for d in drops {
                        self.spawn_at_location(lp, Vec3::new(at[0], at[1], at[2]), 0.0, d);
                    }
                    self.server_play_sound("minecraft:entity.armadillo.scute_drop", at, 1.0, pitch);
                    let ctx = self.who_context(lp, Some(Who::Mob(mob)), None);
                    self.post_game_event(lp, "minecraft:entity_place", at, ctx);
                }
                MobEvent::LayEgg { mob, at, pitch } => {
                    // Chicken.aiStep: `dropFromGiftLootTable` says whether
                    // anything dropped; only then the sound and the game event.
                    if self.drop_gift_loot(lp, mob, "minecraft:gameplay/chicken_lay", at) {
                        self.server_play_sound("minecraft:entity.chicken.egg", at, 1.0, pitch);
                        let ctx = self.who_context(lp, Some(Who::Mob(mob)), None);
                        self.post_game_event(lp, "minecraft:entity_place", at, ctx);
                    }
                }
                MobEvent::GiftLoot { mob, table, at } => {
                    // Turtle.ageBoundaryReached and Panda.afterSneeze: only
                    // with mob loot on.
                    if matches!(
                        table,
                        "minecraft:gameplay/turtle_grow" | "minecraft:gameplay/panda_sneeze"
                    ) && !self
                        .common
                        .ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS)
                    {
                        continue;
                    }
                    self.drop_gift_loot(lp, mob, table, at);
                }
            }
        }
        Ok(())
    }
    pub fn hurt_player_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        damage_type: &str,
        amount: f32,
    ) {
        let mut canceled = false;
        let attack = self.current_attack(lp);
        if lp.common.pl.player.is_some()
            && let Some(id) = self.common.health_resources.damage.id(damage_type)
            && let Ok(o) =
                self.hurt_player_equipment(lp, id, amount, None, false, 0, false, &attack, None)
        {
            canceled = o.canceled;
        }
        lp.pl.combat.0.forget_noted(canceled);
        self.finish_guest_damage(lp);
    }
    /// `hurtServer` on the player. `from` is the source's position (none: no
    /// direction), `known`: the causing mob when it is given (`/damage`),
    /// else the melee attacker is the mob nearest to `from`.
    pub fn hurt_player_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        amount: f32,
        from: Option<[f64; 3]>,
        damage_type: &str,
        known: KnownCause,
        by_creative_player: bool,
    ) -> bool {
        self.hurt_player_from_inner(
            lp,
            amount,
            from,
            damage_type,
            known,
            by_creative_player,
            true,
        )
    }

    fn hurt_player_from_inner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        amount: f32,
        from: Option<[f64; 3]>,
        damage_type: &str,
        known: KnownCause,
        by_creative_player: bool,
        post_attack: bool,
    ) -> bool {
        let rocket = std::mem::take(&mut lp.pl.combat.0.rocket_hit);
        let pierce = std::mem::take(&mut lp.pl.combat.0.piercing_hit);
        let melee = lp.pl.combat.0.melee_mob.take();
        let projectile = rocket
            || world_stations!(self)
                .enchantments
                .damage_tags
                .get("minecraft:is_projectile")
                .is_some_and(|t| t.contains(damage_type));
        let blocking = self.player_blocking(lp, from, damage_type, pierce);
        let raised = blocking.is_some();
        let owner = lp.pl.combat.0.projectile_owner.take();
        let current = lp.pl.combat.0.attack();
        let player_melee = known == KnownCause::Infer
            && melee.is_none()
            && current.projectile.is_none()
            && current.direct.is_none()
            && current
                .enchantment_attacker
                .as_ref()
                .is_some_and(|actor| actor.kind.as_ref() == "minecraft:player");
        let attacker = match known {
            KnownCause::Entity(id) => Some(id),
            KnownCause::Attack | KnownCause::None => None,
            KnownCause::Infer if melee.is_some() => melee,
            KnownCause::Infer if player_melee => None,
            KnownCause::Infer => from
                .filter(|_| !projectile && damage_type != "minecraft:player_attack")
                .and_then(|from| {
                    let lv = &lp.common.lv;
                    lv.bodies
                        .mobs
                        .iter()
                        .filter(|&(key, _)| {
                            mob_synced_ref(&lv.store, key).is_some_and(|s| s.alive())
                        })
                        .filter_map(|(key, _)| lv.store.base(key))
                        .min_by(|a, b| {
                            let d = |base: &EntityBase| {
                                let p = base.position();
                                (p.x - from[0]).powi(2) + (p.z - from[2]).powi(2)
                            };
                            d(a).total_cmp(&d(b))
                        })
                        .map(|base| base.id.get())
                }),
        };
        let mut attack = match attacker.or(owner) {
            Some(id) => self.attack_of(lp, id as i32),
            None => self.current_attack(lp),
        };
        attack.projectile = current.projectile;
        attack.projectile_kind = current.projectile_kind;
        attack.projectile_type = current.projectile_type;
        attack.enchantment_direct = current.enchantment_direct.clone();
        attack.direct = if player_melee {
            Some(attack.attacker)
        } else {
            current.direct
        };
        attack.direct_kind = current.direct_kind;
        attack.direct_type.clone_from(&current.direct_type);
        attack.position = from;
        attack.projectile_weapon = current.projectile_weapon.clone();
        if let Some(a) = attacker.or(owner) {
            self.note_attacker(lp, damage_type, a);
        }
        if let Some((id, name)) = lp.pl.combat.0.projectile_attacker.take() {
            self.note_named_attacker(lp, damage_type, id, name);
        }
        if let Some(name) = lp.pl.combat.0.projectile_direct.take() {
            self.note_direct_entity(lp, damage_type, name);
        }
        let living_cause = attacker.or(owner).is_some();
        let owner = owner.filter(|_| projectile);
        let causing = match known {
            KnownCause::Infer => attacker.or(owner).map_or(attack.attacker, |id| id as i32),
            KnownCause::Attack => attack.attacker,
            KnownCause::Entity(id) => id as i32,
            KnownCause::None => 0,
        };
        let mut outcome = sunrise_sim::health::BlockOutcome::default();
        let mut default_push: Option<([f64; 2], HurtSource<'_>)> = None;
        let events_before = lp.common.pl.player.as_ref().map_or(0, |p| p.events.len());
        let damage_outcome = if let Some(id) = self.common.health_resources.damage.id(damage_type) {
            let weapon =
                self.player_armor_weapon(&attack, attack.player_source(damage_type, causing));
            self.hurt_player_equipment(
                lp,
                id,
                amount,
                blocking,
                living_cause,
                causing,
                by_creative_player,
                &attack,
                weapon,
            )
        } else {
            Ok(Default::default())
        };
        if let Ok(o) = damage_outcome
            && let Some(player) = lp.common.pl.player.as_mut()
            && {
                outcome = o;
                o.hurt
            }
            && o.knockback
        {
            let (xd, zd) = from.map_or((0.0, 0.0), |from| {
                (from[0] - player.position.x, from[2] - player.position.z)
            });
            if o.blocked <= 0.0 {
                player.health.indicate_damage(xd, zd, player.yaw);
            }
            let source = HurtSource {
                damage_type,
                causing,
                direct: attack.projectile_direct(damage_type),
                position: None,
                direct_type: None,
            };
            default_push = Some(([xd, zd], source));
        }
        if let Some(p) = lp.common.pl.player.as_ref()
            && p.events.get(events_before..).is_some_and(|new| {
                new.iter().any(|e| {
                    matches!(
                        e,
                        sunrise_sim::motion::MotionEvent::Health(HealthEvent::Phase(
                            "thorns-sound"
                        ))
                    )
                })
            })
        {
            let at = [p.position.x, p.position.y, p.position.z];
            self.server_play_sound("minecraft:enchant.thorns.hit", at, 1.0, 1.0);
        }
        lp.pl.combat.0.forget_noted(outcome.canceled);
        if mod_api::__private::listened(mod_api::HookId::LivingKnockback)
            && lp.common.pl.player.as_ref().is_some_and(|player| {
                player.events[events_before..].iter().any(|event| {
                    matches!(
                        event,
                        sunrise_sim::motion::MotionEvent::Health(HealthEvent::Criterion { .. })
                    )
                })
            })
        {
            self.commit_pending_hurt_memories(lp, damage_type, Some(&attack));
        }
        if outcome.hurt || outcome.sound {
            let source = attacker
                .or(owner)
                .and_then(|id| self.mob_read_by_id(lp, id))
                .map(|r| self.mob_entity(lp, r.mob, r.base, r.synced));

            self.trigger_entity_hurt_player(
                lp,
                &sunrise_sim::advancements::DamageView {
                    kind: damage_type.to_owned(),
                    direct: if rocket {
                        Some(sunrise_sim::advancements::EntityView {
                            kind: "minecraft:firework_rocket".to_owned(),
                            position: from.unwrap_or_default(),
                            ..Default::default()
                        })
                    } else {
                        source.clone().filter(|_| !projectile)
                    },
                    is_direct: !projectile,
                    source,
                    original: amount,
                    actual: outcome.dealt,
                    blocked: outcome.blocked > 0.0,
                },
            );
        }
        if raised {
            let source = HurtSource {
                damage_type,
                causing,
                direct: attack.projectile_direct(damage_type),
                position: None,
                direct_type: None,
            };
            self.after_block(lp, outcome, (attacker, projectile), source, &attack);
        }
        if let Some(([xd, zd], source)) = default_push {
            self.knock_back_player(lp, f64::from(0.4_f32), xd, zd, source, &attack, amount);
            if let Some(p) = lp.common.pl.player.as_mut()
                && let Some(r) = p.hurt_log.last_mut()
            {
                r.knockback = Some([p.velocity.x, p.velocity.y, p.velocity.z]);
            }
        }
        self.finish_guest_damage(lp);
        if post_attack
            && outcome.hurt
            && attack.projectile.is_none()
            && attacker.or(owner).is_some()
            && damage_type != "minecraft:thorns"
        {
            let source = attack.player_source(damage_type, causing);
            self.post_attack_from_hand(
                lp,
                self.own_entity_id(lp) as u32,
                "minecraft:player",
                &attack,
                source,
            );
        }
        outcome.hurt
    }
    /// Right click on a mob (Mob.interact / mobInteract), on the mob under the
    /// crosshair or on the one a guest's interact packet named: returns true
    /// when consumed.
    pub fn interact_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Option<InteractTarget>,
    ) -> Result<bool> {
        let Some(key) = self.mob_interaction_target(lp, target) else {
            return Ok(false);
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return Ok(false);
        };
        // CamelHusk.interact: any click on it keeps it (`setPersistenceRequired`).
        sunrise_sim::mobs::camel::keep_on_interact(m);
        // PlayerInteractTrigger: the name tag as it was before it named the mob.
        let used = self.common.held(&lp.common).cloned();
        if self.name_mob(lp, key) {
            self.trigger_interacted_with(lp, key, used.as_ref());
            return Ok(true);
        }
        // Shears ask the mob's entity parts first, then fire `player_shear_entity`.
        if self.held_shears(lp, ability::SHEARS_HARVEST) {
            if let Some(consumed) = self.player_shear(lp, key) {
                return Ok(consumed);
            }
            // The shear hook may have removed the mob: its key resolves to nothing then.
            if !lp.common.lv.bodies.mobs.contains(key) {
                return Ok(true);
            }
        }
        if self.spawn_egg_offspring(lp, key) {
            self.swing_arm(lp);
            return Ok(true);
        }
        {
            let item = self
                .common
                .held(&lp.common)
                .map(|h| h.item.to_string())
                .unwrap_or_default();
            let used = self.common.held(&lp.common).cloned();
            if let Some(context) = self.interact_leash_with_item_context(lp, key, &item) {
                let used = match context {
                    super::leads::LeashInteraction::WithItem => used,
                    super::leads::LeashInteraction::WithoutItem => {
                        Some(ItemStack::new("minecraft:air", 0))
                    }
                };
                self.trigger_interacted_with(lp, key, used.as_ref());
                self.swing_arm(lp);
                return Ok(true);
            }
        }
        let held = self.common.held(&lp.common).cloned();
        let item = held
            .as_ref()
            .map(|h| h.item.to_string())
            .unwrap_or_default();
        let shears = self.held_shears(lp, ability::SHEARS_HARVEST);
        // Bucketable.bucketMobPickup: a water bucket scoops up a fish, a
        // tadpole or an axolotl, with the data its bucket carries.
        if item == "minecraft:water_bucket"
            && let Some((m, base)) = lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .zip(lp.common.lv.store.base(key).copied())
            && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
            && synced.alive()
            && let Some((bucket, sound)) = bucketable(m.species())
        {
            let mut filled = ItemStack::new(bucket, 1);
            filled.extra = Some(Box::new(sunrise_sim::entity_nbt::bucket_components(
                m, &base, synced,
            )));
            let center = m.center(&base).components();
            self.server_play_sound(sound, center, 1.0, 1.0);
            self.trigger_item(lp, "minecraft:filled_bucket", &filled);
            // PlayerInteractTrigger: the water bucket as it was, and the mob picked up.
            self.trigger_interacted_with(lp, key, held.as_ref());
            let species = bucket.trim_end_matches("_bucket").to_owned();
            let id = base.id.get() as i32;
            // Leashable.dropLeash, then discard.
            self.break_leash(lp, id as u32, true, false);
            self.remove_mob_now(lp, id as u32, false);
            if lp.common.pl.creative {
                if let Some(rest) = self.add_stack_to_inventory(lp, filled) {
                    self.spawn_item(
                        lp,
                        rest,
                        self.common.eye_position(&lp.common).unwrap_or([0.0; 3]),
                        [0.0; 3],
                        40,
                    );
                }
            } else {
                *self.common.held_mut(&mut lp.common) = Some(filled);
            }
            if let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            ) {
                self.native_player_bucket_entity(lp, player, &name, id, &species);
            }
            self.swing_arm(lp);
            return Ok(true);
        }
        // AgeableMob.mobInteract: a golden dandelion on a baby freezes its
        // growth, or lets it grow again.
        if let Some((m, base)) = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .zip(lp.common.lv.store.base(key))
            && mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            && self.age_lock_takes(m, &item)
        {
            let entity_id = base.id.get();
            self.set_age_locked(lp, key);
            if let (Some(player), Some(name), Some(locked)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
                mob_synced_ref(&lp.common.lv.store, key).map(|s| s.age_locked()),
            ) {
                self.native_player_toggle_entity_age_lock(lp, player, &name, entity_id, locked);
            }
            self.trigger_interacted_with(lp, key, held.as_ref());
            self.swing_arm(lp);
            return Ok(true);
        }
        let creative = lp.common.pl.creative;
        // The hand's slot (Player.interactOn passes the hand).
        let selected = self.common.held_slot(&lp.common);
        // Panda.mobInteract: bamboo, or a click on a panda lying on its back.
        if mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
            .is_some_and(|r| r.mob.species() == Species::Panda && r.synced.alive())
        {
            let taken = self.interact_panda(lp, key, &item);
            if taken {
                self.swing_arm(lp);
            }
            return Ok(taken);
        }
        if self.interact_zombie_villager(lp, key, &item) {
            return Ok(true);
        }
        if self.interact_trader(lp, key, &item)? {
            self.swing_arm(lp);
            return Ok(true);
        }
        if lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .is_some_and(|m| !m.kind.food.contains(&item))
            && self.server_interact_sheep_dye(lp, key, self.common.hand)
        {
            // PlayerInteractTrigger: the dye as it was before it coloured the sheep.
            self.trigger_interacted_with(lp, key, held.as_ref());
            self.swing_arm(lp);
            return Ok(true);
        }
        if self.interact_allay(lp, key, held.as_ref()) {
            self.swing_arm(lp);
            return Ok(true);
        }
        if self.interact_sulfur_cube(lp, key, &item) || self.interact_armadillo(lp, key, &item) {
            self.trigger_interacted_with(lp, key, held.as_ref());
            self.swing_arm(lp);
            return Ok(true);
        }
        if self.interact_copper_golem(lp, key, &item) {
            self.swing_arm(lp);
            return Ok(true);
        }
        if self.interact_shear_mob(lp, key, shears) {
            self.swing_arm(lp);
            return Ok(true);
        }
        if let Some(sheared) = self.shear_saddle(lp, key) {
            if sheared {
                self.swing_arm(lp);
            }
            return Ok(sheared);
        }
        // AbstractHorse.mobInteract: feed, equip or ride.
        if self.interact_mount(lp, key, &item) {
            self.swing_arm(lp);
            return Ok(true);
        }
        // PiglinAi.mobInteract: hand over barter currency to admire.
        if lp.common.lv.bodies.mobs.contains(key)
            && mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            && held.as_ref().is_some_and(|h| self.give_piglin(lp, key, h))
        {
            self.swing_arm(lp);
            if !creative {
                self.consume_player_slot(lp, selected, 1);
            }
            return Ok(true);
        }
        // Creeper.mobInteract: any item in #creeper_igniters, damaged when it
        // is damageable and used up otherwise.
        let creeper_igniter = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:creeper_igniters")
            .is_some_and(|t| t.contains(&*item));
        let fish = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:fishes")
            .is_some_and(|t| t.contains(&*item));
        let damageable = self
            .common
            .res
            .items()
            .get(&item)
            .is_some_and(|i| i.max_damage > 0);
        // Wolf.mobInteract / Cat.mobInteract read active collar-dye tags and stack effective dye.
        let items = world_items!(self);
        let wolf_collar_dye = items
            .item_tags
            .get("minecraft:wolf_collar_dyes")
            .is_some_and(|t| t.contains(&*item));
        let cat_collar_dye = items
            .item_tags
            .get("minecraft:cat_collar_dyes")
            .is_some_and(|t| t.contains(&*item));
        let parrot_poisonous = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:parrot_poisonous_food")
            .is_some_and(|t| t.contains(&*item));
        let player_at = self.common.eye_position(&lp.common);
        let player_feet = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let acting = self.acting_player_uuid(lp);
        let (acting_id, acting_entity_id) = (self.native_acting_id(lp), self.own_entity_id(lp));
        let sneaking = self.server_acting_sneak(lp);
        let held_damage = held.as_ref().map_or(0, |h| h.damage as i32);
        let held_extra = held.as_ref().and_then(|h| h.extra.clone());
        let feeder = sunrise_sim::health::Attack {
            player_uuid: self.player_uuid_of(lp, self.server.players.actor_conn()),
            ..Default::default()
        };
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return Ok(false);
        };
        let mut base_dirty = false;
        let credit_plan =
            self.prepare_knockback_credit(lp, base.id.get() as i32, Some(Who::Player), &feeder);
        let removes_armor = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .is_some_and(|m| m.species() == Species::Wolf)
            && self.held_shears(lp, ability::SHEARS_REMOVE_ARMOR);
        let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key).filter(|s| s.alive())
        else {
            return Ok(false);
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return Ok(false);
        };
        let species = m.species();
        let center = m.center(&base).components();
        // Wolf armor the owner takes off with shears or leaves a dropped stack of.
        let mut armor_drop: Option<ItemStack> = None;
        let mut equip_event: Option<bool> = None;
        let mut consume = false;
        let mut give: Option<&str> = None;
        let mut sound: Option<(&str, f32, f32)> = None;
        // Sounds played as vanilla plays them: (event, volume, pitch) at the feet.
        let mut eat: Option<(Cow<'static, str>, f32, f32)> = None;
        let mut shear = None;
        let feet = base.position().components();
        let chunk = (feet[0].floor() as i32 >> 4, feet[2].floor() as i32 >> 4);
        let mut handled = true;
        let mut ignited_creeper = false;
        let mut clear_wolf_target = false;
        let mut drops: Vec<ItemStack> = Vec::new();
        // The shearing table rolled, for the mods.
        let mut drops_table = String::new();
        let mob = (
            base.id.get(),
            sunrise_gameplay_common::game::native_hooks::mob_kind(m),
        );
        // `Sheep.shear` adds a spread on top of the ItemEntity's own motion.
        let mut wool = false;
        let is_food = m.kind.food.contains(&item);
        let collar_dye = held
            .as_ref()
            .and_then(|stack| world_recipes!(self).effective_dye(stack))
            .map(|c| c as u8)
            .filter(|&c| c != m.extra.color);
        let baby_turtle = species == Species::Turtle && m.is_baby();
        // MushroomCow.getEffectsFromItemStack: the item's block supplies them.
        let stew_effects = (species == Species::Mooshroom && m.extra.variant == 1 && !m.is_baby())
            .then(|| world_items!(self).suspicious_stew_effects(&item))
            .flatten();
        let mut give_stew: Option<Vec<(Arc<str>, i32)>> = None;
        // `Some(true)` for the four spell particles, `Some(false)` for the two
        // smoke puffs of a cow that already holds effects.
        let mut stew_particles: Option<bool> = None;
        // `Ocelot.mobInteract`: whether the fish won its trust.
        let mut ocelot_trust: Option<bool> = None;
        match species {
            Species::Cow | Species::Mooshroom if item == "minecraft:bucket" && !m.is_baby() => {
                give = Some("minecraft:milk_bucket");
                consume = true;
                sound = Some(("entity.cow.milk", 1.0, 1.0));
            }
            // Goat.mobInteract: a bucket on an adult gives milk.
            Species::Goat if item == "minecraft:bucket" && !m.is_baby() => {
                give = Some("minecraft:milk_bucket");
                consume = true;
                let milk = if synced
                    .species()
                    .and_then(|s| s.screaming())
                    .unwrap_or(false)
                {
                    "entity.goat.screaming.milk"
                } else {
                    "entity.goat.milk"
                };
                sound = Some((milk, 1.0, 1.0));
            }
            // MushroomCow.mobInteract: a bowl gives back what a flower left as
            // a suspicious stew, or plain stew when it holds no effects.
            Species::Mooshroom if item == "minecraft:bowl" && !m.is_baby() => {
                consume = true;
                match m.extra.stew_effects.take() {
                    Some(effects) => {
                        give = Some("minecraft:suspicious_stew");
                        give_stew = Some(effects);
                        // `playSound(.., 1.0F, 1.0F)` at the feet.
                        eat = Some((Cow::Borrowed("entity.mooshroom.suspicious_milk"), 1.0, 1.0));
                    }
                    None => {
                        give = Some("minecraft:mushroom_stew");
                        sound = Some(("entity.mooshroom.milk", 1.0, 1.0));
                    }
                }
            }
            Species::Mooshroom if shears && !m.is_baby() => {
                let player = Some(self.native_acting_id(lp));
                self.shear_mooshroom(lp, key, player, held.as_ref().expect("held shears"));
                let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
                self.post_game_event(lp, "minecraft:shear", feet, ctx);
                self.damage_held_tool(lp);
            }
            // MushroomCow.mobInteract: a brown adult takes the block's effects
            // unless it holds some already, when it only puffs smoke.
            Species::Mooshroom if let Some(effects) = stew_effects => {
                if m.extra.stew_effects.is_some() {
                    stew_particles = Some(false);
                } else {
                    m.extra.stew_effects = Some(effects.to_vec());
                    consume = true;
                    eat = Some((Cow::Borrowed("entity.mooshroom.eat"), 2.0, 1.0));
                    stew_particles = Some(true);
                }
            }
            Species::Sheep
                if shears
                    && !synced.species().and_then(|s| s.sheared()).unwrap_or(false)
                    && !m.is_baby() =>
            {
                shear = Some((mob.0, synced.silent()));
                if let Some(species) = synced.species_mut() {
                    species.set_sheared(true);
                }
                let color = sunrise_level::dyes::DYE_NAMES[m.extra.color as usize & 15];
                drops_table = format!("minecraft:shearing/sheep/{color}");
                // Shearable.dropFromShearingLootTable: ORIGIN, THIS_ENTITY and TOOL.
                drops = self
                    .roll_table_at(
                        lp,
                        &drops_table,
                        Some(feet),
                        held.as_ref(),
                        Some(super::commands::Target::Mob(mob.0)),
                        0.0,
                    )
                    .unwrap_or_default();
                wool = true;
                let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
                self.post_game_event(lp, "minecraft:shear", feet, ctx);
                self.damage_held_tool(lp);
            }
            // Entity.interact: shears take a tamed wolf's armor off for its owner.
            Species::Wolf
                if removes_armor
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && m.extra.body_id().is_some()
                    && !sneaking =>
            {
                armor_drop = m.equipment_stacks()[6].clone();
                m.extra.set_body_stack(None);
                eat = Some((Cow::Borrowed("item.armor.unequip_wolf"), 1.0, 1.0));
                equip_event = Some(false);
                self.damage_held_tool(lp);
            }
            // Wolf.mobInteract: heal, dye the collar or sit/stand when tame;
            // a bone tames a wild one a third of the time.
            Species::Wolf if m.extra.tame && is_food && synced.health() < m.attrs.max_health => {
                let heal = self
                    .common
                    .res
                    .items()
                    .get(&item)
                    .and_then(|i| i.food.as_ref())
                    .map_or(2.0, |f| f.0 as f32 * 2.0);
                // TamableAnimal.feed(.., 2.0F, 2.0F): heals twice the nutrition,
                // then playEatingSound, which wolves leave empty.
                m.heal(
                    &base,
                    &mut synced,
                    &self.common.loop_context,
                    &|| crate::game::entity_server::hit_reads_of!(lp; self),
                    heal,
                );
                consume = true;
            }
            // Wolf.mobInteract: #wolf_collar_dyes dyes with a differing effective dye or falls through to super.
            Species::Wolf
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && wolf_collar_dye
                    && collar_dye.is_some() =>
            {
                if let Some(c) = collar_dye {
                    m.extra.color = c;
                }
                consume = true;
            }
            // Wolf.mobInteract: the owner puts wolf armor on a tamed adult.
            Species::Wolf
                if item == "minecraft:wolf_armor"
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && !wolf_collar_dye
                    && m.extra.body_id().is_none()
                    && !m.is_baby() =>
            {
                let mut body = ItemStack::new(item.as_str(), 1);
                body.damage = held_damage.max(0) as u32;
                body.extra = held_extra;
                m.extra.set_body_stack(Some(body));
                consume = true;
                eat = Some((Cow::Borrowed("item.armor.equip_wolf"), 1.0, 1.0));
                equip_event = Some(true);
            }
            // Wolf.mobInteract: an armadillo scute repairs a sitting wolf's
            // armor by an eighth of its durability.
            Species::Wolf
                if item == "minecraft:armadillo_scute"
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && !wolf_collar_dye
                    && m.extra.sitting
                    && m.extra.body_id().is_some()
                    && m.extra.body_damage() > 0 =>
            {
                let max_damage = m
                    .extra
                    .body_stack()
                    .map_or(0, |stack| world_items!(self).stack_max_damage(stack));
                m.extra
                    .set_body_damage(m.extra.body_damage() - (max_damage as f32 * 0.125) as i32);
                consume = true;
                eat = Some((Cow::Borrowed("item.wolf_armor.repair"), 1.0, 1.0));
            }
            // Wolf.mobInteract: Animal.mobInteract first breeds an adult or
            // grows a baby with the food; only when it did not does the owner
            // make the pet sit or stand.
            Species::Wolf
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && !wolf_collar_dye
                    && !(is_food && takes_food(m, synced.read())) =>
            {
                m.extra.sitting = !m.extra.sitting;
                m.ai.jumping = false;
                m.nav_stop();
                clear_wolf_target = true;
                lp.common.lv.world.modified.insert(chunk);
            }
            Species::Wolf
                if !m.extra.tame
                    && item == "minecraft:bone"
                    && !sunrise_sim::mobs::tame::angry(m) =>
            {
                consume = true;
                let rolled = m.random.next_int_bound(3).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(lp, key, acting_id, acting_entity_id);
                if tamed && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    sunrise_sim::mobs::tame::set_tame(m, &mut synced, true);
                    m.extra.owner = Some(acting);
                    m.persistent = true;
                    m.nav_stop();
                    clear_wolf_target = true;
                    m.extra.sitting = true;
                }
                self.after_taming_roll(lp, key, tamed);
                self.mark_mob_chunk(lp, key);
            }
            // Cat.mobInteract: #cat_collar_dyes dyes with a differing effective dye or skips healing to super/sit.
            Species::Cat
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && cat_collar_dye
                    && collar_dye.is_some() =>
            {
                if let Some(c) = collar_dye {
                    m.extra.color = c;
                }
                m.persistent = true;
                consume = true;
            }
            Species::Cat
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && !cat_collar_dye
                    && is_food
                    && synced.health() < m.attrs.max_health =>
            {
                let heal = self
                    .common
                    .res
                    .items()
                    .get(&item)
                    .and_then(|i| i.food.as_ref())
                    .map_or(1.0, |f| f.0 as f32);
                // TamableAnimal.feed.
                m.heal(
                    &base,
                    &mut synced,
                    &self.common.loop_context,
                    &|| crate::game::entity_server::hit_reads_of!(lp; self),
                    heal,
                );
                consume = true;
                let variants = world_variants!(self);
                eat = eating_sound_with_variants(
                    m,
                    synced.read(),
                    lp.common.lv.world.random.get_mut(),
                    Some(variants),
                );
            }
            // Cat.mobInteract: Animal.mobInteract first breeds an adult or
            // grows a baby with the food; only when it did not does the owner
            // make the pet sit or stand.
            Species::Cat
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && !(is_food && takes_food(m, synced.read())) =>
            {
                m.extra.sitting = !m.extra.sitting;
                lp.common.lv.world.modified.insert(chunk);
            }
            // Parrot.mobInteract: the owner makes a tame parrot on the ground
            // sit or stand (poisonous food is handled apart).
            Species::Parrot
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && base.flags.contains(BaseFlags::ON_GROUND)
                    && !parrot_poisonous =>
            {
                m.extra.sitting = !m.extra.sitting;
                lp.common.lv.world.modified.insert(chunk);
            }
            Species::Cat if !m.extra.tame && is_food => {
                consume = true;
                m.persistent = true;
                let rolled = m.random.next_int_bound(3).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(lp, key, acting_id, acting_entity_id);
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    if tamed {
                        m.extra.tame = true;
                        m.extra.owner = Some(acting);
                        m.extra.sitting = true;
                    }
                    let variants = world_variants!(self);
                    eat = eating_sound_with_variants(
                        m,
                        synced.read(),
                        lp.common.lv.world.random.get_mut(),
                        Some(variants),
                    );
                }
                self.after_taming_roll(lp, key, tamed);
                self.mark_mob_chunk(lp, key);
            }
            // IronGolem.mobInteract: an iron ingot repairs 25 health.
            Species::IronGolem
                if item == "minecraft:iron_ingot" && synced.health() < m.attrs.max_health =>
            {
                m.heal(
                    &base,
                    &mut synced,
                    &self.common.loop_context,
                    &|| crate::game::entity_server::hit_reads_of!(lp; self),
                    25.0,
                );
                consume = true;
                eat = Some((
                    Cow::Borrowed("entity.iron_golem.repair"),
                    1.0,
                    m.golem_repair_pitch(),
                ));
            }
            Species::Creeper if creeper_igniter => {
                m.extra.flag = true;
                ignited_creeper = true;
                // FIRECHARGE_USE for a fire charge, else FLINTANDSTEEL_USE,
                // at the creeper's feet with a pitch from its own random.
                let event = if item == "minecraft:fire_charge" {
                    "item.firecharge.use"
                } else {
                    "item.flintandsteel.use"
                };
                eat = Some((Cow::Borrowed(event), 1.0, m.random.next_float() * 0.4 + 0.8));
                if damageable {
                    self.damage_held_tool(lp);
                } else {
                    consume = true;
                }
            }
            // Parrot.mobInteract: #parrot_poisonous_food (a cookie) poisons the
            // parrot for 45 s and then hurts it with a player attack of
            // Float.MAX_VALUE, which an invulnerable one shrugs off.
            Species::Parrot
                if self
                    .common
                    .res
                    .items()
                    .item_tags
                    .get("minecraft:parrot_poisonous_food")
                    .is_some_and(|t| t.contains(&*item)) =>
            {
                consume = true;
                let id = base.id.get();
                self.add_mob_effect(
                    lp,
                    id,
                    sunrise_level::effects::EffectInstance::new("poison", 900, 0),
                    None,
                );
                let hit_dim = lp.common.lv.dim();
                if let Some(mut base) = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .filter(|b| !b.is_removed())
                    .copied()
                    && let Some(mut hit_synced) = lend_mob_synced(&lp.common.lv.store, key)
                    && lp.common.lv.bodies.mobs.contains(key)
                {
                    self.journal_living(lp, key);
                    let mut credit = credit_plan.lend(key, &mut lp.common.lv.bodies.living);
                    let m = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .expect("parrot still resident");
                    let hurt = m.damage(
                        &mut base,
                        &mut hit_synced,
                        crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                            self,
                            &sunrise_sim::health::NO_ATTACK,
                            &mut credit,
                            None
                        ),
                        f32::MAX,
                        sunrise_sim::mobs::Damage::player(player_at.unwrap_or(center)),
                    );
                    drop(credit);
                    self.settle_mob_row(lp, key, Some(&base), Some(&hit_synced));
                    if let Some((key, hurt)) = self.complete_mob_hurt(lp, key, hurt) {
                        // The feeder gets the kill, as for a normal player attack.
                        if hurt {
                            self.remember_mob_player_credit(lp, id);
                        }
                        self.finish_mob_damage_at(lp, key);
                    }
                }
            }
            // Parrot.mobInteract: parrot food may tame a wild one (one time in
            // ten); a parrot never takes it as Animal food (isFood is false).
            Species::Parrot if !m.extra.tame && is_food => {
                consume = true;
                if !synced.silent() {
                    let pitch = 1.0 + (m.random.next_float() - m.random.next_float()) * 0.2;
                    eat = Some((Cow::Borrowed("entity.parrot.eat"), 1.0, pitch));
                }
                let rolled = m.random.next_int_bound(10).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(lp, key, acting_id, acting_entity_id);
                if tamed && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.tame = true;
                    m.extra.owner = Some(acting);
                }
                self.after_taming_roll(lp, key, tamed);
            }
            // Dolphin.mobInteract: a fish makes a baby grow by a tenth and an
            // adult remember it (`gotFish`), to swim to a treasure.
            Species::Dolphin if fish => {
                eat = Some((Cow::Borrowed("entity.dolphin.eat"), 1.0, 1.0));
                if sunrise_sim::mobs::ai::can_age_up(m, synced.read()) {
                    let secs = ((-m.extra.age / 20) as f32 * 0.1) as i32;
                    sunrise_sim::mobs::ai::age_up(m, &mut base, &mut synced, secs, true);
                    base_dirty = true;
                } else {
                    m.extra.flag = true;
                }
                consume = true;
            }
            // Tadpole.feed: frog food ages it by a tenth of the time left to
            // grow into a frog (it grows on its next tick once past 24000).
            Species::Tadpole if is_food && !synced.age_locked() => {
                consume = true;
                let left = 24_000 - m.extra.age;
                m.extra.age += ((left / 20) as f32 * 0.1) as i32 * 20;
                // One happy villager particle at rest about the body.
                self.common.particles_around_mob(
                    base.id.get(),
                    "happy_villager",
                    sunrise_level::particle_options::Burst::HORSE_EATING,
                );
            }
            // Bee.mobInteract: a wither rose or an open eyeblossom is eaten for
            // its `getBeeInteractionEffect` instead of breeding the bee.
            Species::Bee
                if is_food
                    && matches!(
                        &*item,
                        "minecraft:wither_rose" | "minecraft:open_eyeblossom"
                    ) =>
            {
                let id = base.id.get();
                let effect = if &*item == "minecraft:wither_rose" {
                    sunrise_level::effects::EffectInstance::new("wither", 40, 0)
                } else {
                    sunrise_level::effects::EffectInstance::new("poison", 25, 0)
                };
                self.add_mob_effect(lp, id, effect, None);
                consume = true;
            }
            // Ocelot.mobInteract: raw fish from a hand within 3 blocks, while it comes for the
            // food (`temptGoal.isRunning`), is used up; one time in three it trusts the player
            // (entity event 41, hearts), otherwise smoke (event 40). Anything else is
            // `Animal.mobInteract`.
            Species::Ocelot
                if is_food
                    && !synced.species().and_then(|s| s.trusting()).unwrap_or(false)
                    && m.ai.goals.is_running("OcelotTemptGoal")
                    && player_feet.is_some_and(|p| {
                        let d = [p[0] - feet[0], p[1] - feet[1], p[2] - feet[2]];
                        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 9.0
                    }) =>
            {
                consume = true;
                let trusts = m.random.next_int_bound(3).unwrap_or(1) == 0;
                if trusts && let Some(species) = synced.species_mut() {
                    species.set_trusting(true);
                }
                ocelot_trust = Some(trusts);
            }
            // HappyGhast.canFallInLove: never, so only a ghastling takes food.
            _ if is_food
                && m.kind.flags.animal
                && species != Species::Parrot
                && (species != Species::HappyGhast || m.is_baby()) =>
            {
                // Animal.mobInteract: breed adults, speed up babies, then
                // playEatingSound (silent unless the species overrides it).
                let variants = world_variants!(self);
                match feed_animal_with_variants(
                    m,
                    &mut base,
                    &mut synced,
                    lp.common.lv.world.random.get_mut(),
                    Some(acting),
                    Some(variants),
                ) {
                    Some(sound) => {
                        base_dirty = true;
                        consume = true;
                        eat = sound;
                        // Axolotl.usePlayerItem: a tropical fish bucket is
                        // emptied into a water bucket in its place.
                        if species == Species::Axolotl && &*item == "minecraft:tropical_fish_bucket"
                        {
                            give = Some("minecraft:water_bucket");
                        }
                        // Animal.setInLove: entity event 18 (a baby that
                        // only grew is not in love).
                        if m.extra.in_love > 0 {
                            let id = base.id.get();
                            let kind = m.kind.id.clone();
                            let actor_conn = self.server.players.actor_conn();
                            self.set_living_love(lp, key, Some(actor_conn));
                            self.native_entity_enter_love_mode(
                                lp,
                                id,
                                &kind,
                                self.server.players.actor_uuid(),
                            );
                            self.mob_event_particles(lp, id, 18);
                        }
                    }
                    // Animal.mobInteract still consumes the client click when
                    // an adult cannot breed, without swinging or taking food.
                    None => return Ok(true),
                }
            }
            _ => handled = false,
        }
        if !handled {
            return Ok(false);
        }
        self.settle_mob_row(lp, key, base_dirty.then_some(&base), Some(&synced));
        if clear_wolf_target {
            self.set_event_ai_target(lp, mob.0, None, self.server.players.actor_conn());
        }
        if ignited_creeper {
            self.native_creeper_ignite(
                lp,
                mob.0,
                sunrise_sim::lan::playerdata::ints_uuid(acting),
                &item,
            );
        }
        if let Some(trusts) = ocelot_trust {
            // `spawnTrustingParticles` on the clients: entity event 41 (hearts) or 40 (smoke).
            self.mob_event_particles(lp, mob.0, if trusts { 41 } else { 40 });
        }
        if let Some(fresh) = stew_particles {
            // `SpellParticleOption.create(EFFECT, -1, 1)` is the plain white
            // effect particle; the smoke is the already-fed answer.
            let ty = if fresh {
                ParticleType::Effect
            } else {
                ParticleType::Smoke
            };
            let at = [feet[0], feet[1] + 0.5, feet[2]];
            let (spread, count) = ([0.5, 0.0, 0.5], if fresh { 4 } else { 2 });
            // shortcut: scalar speed models DEFAULT randomization; 26.3 sends
            // ALTERNATIVE_WITH_SPEED with a per-axis maximum speed.
            self.server_send_particles(
                sunrise_sim::lan::server_effects::ServerQueuedParticle {
                    dimension: lp.common.lv.dim().id(),
                    particle: sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                    at,
                    spread,
                    speed: [0.2; 3],
                    count,
                    randomization: 0,
                    except: None,
                },
                lp,
            );
        }
        // PlayerInteractTrigger: the item used on the mob, once the interaction took.
        self.trigger_interacted_with(lp, key, held.as_ref());
        // Turtle.ageBoundaryReached: food that finishes a baby's growth.
        if baby_turtle
            && lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(|m| !m.is_baby())
        {
            self.handle_mob_events(
                lp,
                vec![MobEvent::GiftLoot {
                    mob: mob.0,
                    table: "minecraft:gameplay/turtle_grow",
                    at: feet,
                }],
            )?;
        }
        self.swing_arm(lp);
        match sound {
            // Sheep.shear: level.playSound(null, this, SHEEP_SHEAR, PLAYERS, 1, 1).
            // DyeItem.interactLivingEntity: level.playSound(player, sheep,
            // DYE_USE, PLAYERS, 1, 1), whose player is left out because their
            // client played it; Sunrise's own client plays it from the packet,
            // so every player gets it.
            Some((s @ ("entity.sheep.shear" | "item.dye.use"), volume, pitch)) => {
                let name = full_id(s);
                let id = mob.0;
                let sound =
                    LevelSound::new(&name, feet, volume, pitch).in_source(SoundSource::Players);
                self.play_bound_sound(sound, id, None);
            }
            Some((s, volume, pitch)) => {
                self.server_play_sound(&full_id(s), feet, volume, pitch);
            }
            None => {}
        }
        if let Some((id, silent)) = shear
            && !silent
        {
            self.play_bound_sound(
                LevelSound::new("minecraft:entity.sheep.shear", feet, 1.0, 1.0)
                    .in_source(SoundSource::Neutral),
                id,
                None,
            );
        }
        if let Some((s, volume, pitch)) = eat {
            let name = full_id(&s);
            if eating_sound_is_bound(species) {
                let id = mob.0;
                let sound =
                    LevelSound::new(&name, feet, volume, pitch).in_source(SoundSource::Neutral);
                self.play_bound_sound(sound, id, None);
            } else {
                self.server_play_sound(&name, feet, volume, pitch);
            }
        }
        if consume && !creative {
            self.consume_player_slot(lp, selected, 1);
        }
        if let Some(g) = give {
            let mut stack = ItemStack {
                item: g.into(),
                count: 1,
                damage: 0,
                extra: None,
            };
            if let Some(effects) = give_stew {
                stack.data_mut().stew_effects = effects;
            }
            if self.common.stack_in(&lp.common, selected).is_none() {
                *self.common.stack_in_mut(&mut lp.common, selected) = Some(stack);
            } else if let Some(rest) = self.add_stack_to_inventory(lp, stack) {
                let at = self.common.eye_position(&lp.common).unwrap_or(center);
                self.spawn_item(lp, rest, at, [0.0, 0.0, 0.0], 40);
            }
        }
        if let Some(stack) = armor_drop {
            // Mob.shearItem: PLAYER_SHEARED_EQUIPMENT with the armor and the wolf.
            if let Some(target) = self.mob_view(lp, key) {
                self.trigger_item_entity(lp, "minecraft:player_sheared_equipment", &stack, &target);
            }
            self.spawn_item(
                lp,
                stack,
                [center[0], center[1] + 0.5, center[2]],
                [0.0; 3],
                10,
            );
        }
        if let Some(equip) = equip_event
            && let Some(pos) = lp.common.lv.store.base(key).map(|b| b.position())
        {
            self.mob_equip_event(lp, mob.0, [pos.x, pos.y, pos.z], equip);
        }
        if !drops.is_empty() {
            let player = Some(self.native_acting_id(lp));
            self.native_use_drops(
                lp,
                &drops_table,
                feet,
                None,
                Some((mob.0, &mob.1)),
                player,
                held.as_ref(),
                &mut drops,
            );
        }
        for stack in drops {
            for _ in 0..stack.count {
                // `spawnAtLocation(stack, 1.0)`: an ItemEntity a block above
                // the feet that starts with the constructor's own motion, and
                // `setDefaultPickUpDelay`. Sheep.shear adds its spread on top;
                // MushroomCow.shear builds the entity by hand instead, so its
                // mushrooms keep the constructor's motion and no pickup delay.
                let mut spread = [0.0; 3];
                if wool {
                    spread[0] = (lp.common.lv.world.random.get_mut().next_float()
                        - lp.common.lv.world.random.get_mut().next_float())
                        as f64
                        * 0.1;
                    spread[1] = lp.common.lv.world.random.get_mut().next_float() as f64 * 0.05;
                    spread[2] = (lp.common.lv.world.random.get_mut().next_float()
                        - lp.common.lv.world.random.get_mut().next_float())
                        as f64
                        * 0.1;
                }
                self.spawn_item_own(
                    lp,
                    ItemStack {
                        count: 1,
                        ..stack.clone()
                    },
                    [feet[0], feet[1] + 1.0, feet[2]],
                    if wool { 10 } else { 0 },
                );
                if let Some(item_key) = mod_api::EntityId::new(self.server.next_entity)
                    .and_then(|id| lp.common.lv.store.by_id(id))
                    .and_then(|e| e.entity_key())
                    .filter(|&k| lp.common.lv.bodies.items.contains(k))
                {
                    self.edit_mob_velocity(lp, item_key, |v| {
                        v.add_vector(Vec3::new(spread[0], spread[1], spread[2]))
                    });
                }
            }
        }
        Ok(true)
    }
    /// The advancement view of mob `key`, None once it left the level.
    fn mob_view(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<sunrise_sim::advancements::EntityView> {
        let lv = &lp.common.lv;
        let r = mob_read(&lv.bodies.mobs, &lv.store, key)?;
        Some(self.mob_entity(lp, r.mob, r.base, r.synced))
    }
    /// `PlayerInteractTrigger`: `stack` as it was before it was used on mob `key`.
    fn trigger_interacted_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: Option<&ItemStack>,
    ) {
        if let Some(stack) = stack
            && let Some(target) = self.mob_view(lp, key)
        {
            self.trigger_item_entity(
                lp,
                "minecraft:player_interacted_with_entity",
                stack,
                &target,
            );
        }
    }
    /// `TamableAnimal.spawnTamingParticles` (entity event 7 or 6), then `tame_animal` and the pet hook once tamed.
    fn after_taming_roll(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        tamed: bool,
    ) {
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return;
        };
        self.mob_event_particles(lp, id, if tamed { 7 } else { 6 });
        if tamed {
            if let Some(view) = self.mob_view(lp, key) {
                self.trigger_entity(lp, "minecraft:tame_animal", "entity", &view);
            }
            self.pet_tamed(lp, key);
        }
    }
    /// Marks the chunk mob `key` stands in as modified.
    fn mark_mob_chunk(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        if let Some(at) = lp.common.lv.store.base(key).map(|b| b.position()) {
            let chunk = (at.x.floor() as i32 >> 4, at.z.floor() as i32 >> 4);
            lp.common.lv.world.modified.insert(chunk);
        }
    }
    pub(in crate::game::server_side) fn killer_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: Option<u32>,
    ) -> Option<u128> {
        match conn {
            // During that guest's own turn, the player in place has their UUID.
            Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                Some(self.server.lan.as_ref()?.hub.guest(conn)?.uuid)
            }
            Some(_) => Some(self.native_acting_id(lp)),
            None if self.server.players.actor_conn().is_none() && lp.common.pl.player.is_some() => {
                Some(self.native_acting_id(lp))
            }
            None => None,
        }
    }
    /// A mob's projectile enters the level.
    pub fn launch_mob_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
    ) {
        self.spawn_mob_projectile(lp, p, velocity, own);
    }
    /// `LivingEntity.die` / `dropAllDeathLoot`. Does not finish a hurt.
    pub fn mob_die(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
    ) {
        let id = base.id.get();
        let position = base.position();
        // Death reads the remembered player without consuming it. A body
        // still in the level can answer getKillCredit after this call.
        let source =
            (!mod_api::__private::mods().is_empty()).then(|| self.mob_damage_source(lp, id, m));
        let killer = self
            .living_credit(lp, id)
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|credit| self.resolve_player_credit(lp, credit));
        if self.mob_death_canceled(lp, id, m) {
            return;
        }
        // LivingEntity.die: a sleeper gets up, and its bed is free again.
        if let Some(bed) = sunrise_sim::mobs::villager::sleeping_pos(m) {
            self.wake_villager(lp, id);
            // The body may be gone already.
            self.set_bed_occupied(lp, bed, false);
        }
        // TamableAnimal.die, before the rest of LivingEntity.die.
        self.tell_owner_pet_died(lp, m, id, killer);
        if let Some(key) = self.mob_key_by_id(lp, id) {
            self.set_living_love(lp, key, None);
        }
        let by_player = m.ai.last_hurt_by_player > 0;
        let mut dying = m.clone();
        // LivingEntity.die: the death is heard, and a sculk catalyst nearby
        // takes the experience (before the loot is dropped). It takes what
        // would drop, whoever killed the mob. Experience the catalyst takes is
        // never dropped, so living_experience_drop does not hear of it.
        self.sculk_mob_died(
            lp,
            MobRead {
                mob: m,
                base,
                synced,
            },
            id,
            position.components(),
        );
        let mut catalyst_xp = 0;
        let consumed = self.catalyst_takes_experience(lp, position.components(), |game, lp| {
            let base = sunrise_sim::mobs::drops::base_experience(&mut dying);
            let reward = game.mob_kill_experience(lp, id, &mut dying, base);
            catalyst_xp = if sunrise_sim::mobs::drops::drops_experience(&dying) {
                reward.max(0) as u32
            } else {
                0
            };
            catalyst_xp
        });
        // CatalystListener: with experience to take, the player who last hurt
        // the mob gets KILL_MOB_NEAR_SCULK_CATALYST.
        if consumed && catalyst_xp > 0 {
            let who = match killer {
                Some(Some(conn)) if self.server.players.actor_conn() == Some(conn) => {
                    Some(super::commands::Target::Player)
                }
                Some(Some(conn)) => Some(super::commands::Target::Guest(conn)),
                Some(None) if self.server.players.actor_conn().is_none() => {
                    Some(super::commands::Target::Player)
                }
                _ => None,
            };
            if let Some(who) = who {
                self.for_player(lp, who, |g, lp| {
                    // CatalystListener: trigger(player, killedEntity, damageSource).
                    let view = g.mob_entity(lp, m, base, synced);
                    let blow = g.last_blow(lp, m);
                    g.trigger_killed_as(
                        lp,
                        "minecraft:kill_mob_near_sculk_catalyst",
                        &view,
                        blow.as_ref(),
                    );
                });
            }
        }
        if let Some(killer) = killer {
            // Only the resolved player receives statistics and advancements.
            match killer {
                Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                    self.as_player(lp, conn, |g, lp| g.credit_kill(lp, m, base, synced));
                }
                _ => self.credit_kill(lp, m, base, synced),
            }
        }
        // The body keeps its scores until it is removed (`ServerLevel.
        // EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`, run by
        // `score_destroyed_entities`): LivingEntity.die does not reset them.
        // Raider.die's hero and Villager.tellWitnessesThatIWasMurdered go to
        // the causing entity, not the credited player: a tame wolf's kill is
        // neither its owner's heroism nor a murder by them.
        let slain_by_player = by_player && !killed_by_mob(m);
        self.raider_died(lp, m, base, synced, slain_by_player, killer.flatten());
        self.villager_murdered(lp, m, base, slain_by_player, killer.flatten());
        let pos = [position.x, position.y + 0.5, position.z];
        let killer_target = killer.map(|conn| match conn {
            Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                super::commands::Target::Guest(conn)
            }
            _ => super::commands::Target::Player,
        });
        // LAST_DAMAGE_PLAYER only while the player is still in the world and
        // the hurt memory lasts (LivingEntity.dropFromLootTable). Experience
        // and equipment use the timer alone (dropExperience / playerKilled):
        // a guest who has left still counts.
        let player = killer
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|conn| self.killer_uuid(lp, conn));
        if let Some(key) = self.mob_key_by_id(lp, id) {
            if let Some(player) = player.filter(|_| m.extra.leash.is_some()) {
                let dim = lp.common.lv.dim();
                self.set_living_lead_killer(lp, key, Some((player, dim)));
            }
            self.drop_death_loot(
                lp,
                key,
                &mut dying,
                player,
                m.ai.last_hurt_by_player > 0,
                killer_target,
                consumed,
                pos,
                source,
            );
        }
        self.finish_mob_death(lp, m, base, &mut dying, source, player);
    }

    /// `AbstractCubeMob.remove` and `LivingEntity.remove`: split, run removal effects,
    /// then retire the body. A failed callback cannot queue the removal for another tick.
    fn complete_mob_removal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        split: bool,
    ) {
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return;
        };
        if !lp.common.lv.bodies.mobs.contains(key) {
            return;
        }
        let removal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (Some(parent), Some(parent_base)) = (
                lp.common.lv.bodies.mobs.get(key),
                lp.common.lv.store.base(key).copied(),
            ) else {
                return;
            };
            let mut random = if split {
                let mut dying = parent.clone();
                let Some(dying_synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                    return;
                };
                self.split_cube_children(lp, &mut dying, &parent_base, dying_synced.read());
                dying.random
            } else {
                parent.random.clone()
            };
            // LivingEntity.remove sees the body's current effects and pose, after the split
            // and child join listeners have had a chance to edit it. Keep the split's draws.
            let lv = &lp.common.lv;
            let Some((parent, base)) = lv.bodies.mobs.get(key).zip(lv.store.base(key)) else {
                return;
            };
            if !parent.extra.effects.is_empty() {
                let names: Vec<String> = parent
                    .extra
                    .effects
                    .iter()
                    .map(|e| e.id.trim_start_matches("minecraft:").to_owned())
                    .collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let silent = mob_synced_ref(&lv.store, key).is_some_and(|s| s.silent());
                let (bounds, silent) = (parent.bounds(base), silent);
                self.effects_on_death(lp, &names, bounds, silent, Some(id), Some(&mut random));
            }
        }));
        if lp.common.lv.bodies.mobs.contains(key) {
            let mounted = lp
                .common
                .lv
                .store
                .riding()
                .is_passenger(ServerOccupant::Entity(key));
            let removed = lp.common.lv.store.base(key).is_none_or(|b| b.is_removed());
            if !removed && (mounted || self.has_seated_passengers(lp, id)) {
                self.finish_mob_removal(lp, id);
            }
            let reason = if lp.common.lv.bodies.mobs.contains(key)
                && mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| !s.alive())
            {
                sunrise_sim::store::base::RemovalReason::Killed
            } else {
                sunrise_sim::store::base::RemovalReason::Discarded
            };
            self.release_living_departure(lp, key, id);
            self.remove_mob_row(lp, key, reason);
        }
        if let Err(payload) = removal {
            std::panic::resume_unwind(payload);
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn complete_mob_removal_for_test(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        split: bool,
    ) {
        self.complete_mob_removal(lp, key, split);
    }

    /// Settle `Mob.doHurtTarget` after the borrowed tick, or `LivingEntity.stabAttack` at the
    /// attacker's `Pause::Stab`, before its `aiStep`.
    fn mob_weapon_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: sunrise_sim::mobs::WeaponHit,
    ) -> bool {
        use sunrise_sim::mobs::{WeaponAttack, WeaponHit};
        let WeaponHit {
            target,
            source,
            weapon,
            amount,
            knockback,
            direction,
            attack: action,
        } = hit;
        let (victim, kind) = match target {
            Who::Player => (self.own_entity_id(lp) as u32, Arc::from("minecraft:player")),
            Who::Mob(id) => {
                let Some((_, mob, base)) = self.mob_and_base(lp, id) else {
                    return false;
                };
                if base.is_removed() {
                    return false;
                }
                (id, Arc::<str>::from(mob.kind.id.as_str()))
            }
        };
        let attack = self.attack_of_who(lp, source.attacker);
        let damage_type = source_damage_type(source);
        let hurt_source = HurtSource {
            damage_type,
            causing: attack.attacker,
            direct: attack.attacker,
            direct_type: attack.direct_type.as_deref(),
            position: source.from,
        };
        let ctx = attack.enchantment_context(hurt_source, &kind);
        let amount = self.evaluate_weapon_damage(lp, &weapon, Some(victim), ctx, amount);
        let hurt = !matches!(
            action,
            WeaponAttack::Stab {
                deals_damage: false,
                ..
            }
        ) && match target {
            Who::Player => self.hurt_player_from_inner(
                lp,
                amount,
                source.from,
                damage_type,
                match source.attacker {
                    Some(Who::Mob(id)) => KnownCause::Entity(id),
                    _ => KnownCause::None,
                },
                false,
                false,
            ),
            Who::Mob(id) => self.mob_hits_mob(lp, id, amount, source),
        };
        let push = |game: &mut Self,
                    lp: &mut crate::game::server_side::ServerTurn,
                    power: f32,
                    apply_blocking| {
            if power > 0.0 {
                game.mob_event_knockback(
                    lp,
                    target,
                    f64::from(power),
                    direction,
                    source,
                    apply_blocking,
                );
                if let Some(Who::Mob(id)) = source.attacker
                    && let Some(attacker) = game.mob_key_by_id(lp, id)
                {
                    game.edit_mob_velocity(lp, attacker, |v| Vec3::new(v.x * 0.6, v.y, v.z * 0.6));
                }
            }
        };
        let stab_push = matches!(
            action,
            WeaponAttack::Stab {
                deals_knockback: true,
                ..
            }
        );
        if stab_push {
            push(self, lp, 0.4, None);
        }
        if stab_push || (hurt && matches!(action, WeaponAttack::Melee { .. })) {
            let power = self.evaluate_weapon_value(
                lp,
                &weapon,
                "minecraft:knockback",
                Some(victim),
                ctx,
                knockback,
            ) / 2.0;
            push(self, lp, power, stab_push.then_some(amount));
        }
        if matches!(
            action,
            WeaponAttack::Stab {
                dismounts: true,
                ..
            }
        ) {
            self.mount_event(lp, &MobEvent::StabDismount { target });
        }
        if hurt {
            self.post_attack_from_hand(lp, victim, &kind, &attack, hurt_source);
            if let WeaponAttack::Melee {
                effect: Some((effect, ticks, amplifier)),
            } = action
            {
                let cause = source.attacker.and_then(|who| match who {
                    Who::Mob(id) => self.entity(lp, id),
                    Who::Player => self.entity(lp, self.own_entity_id(lp) as u32),
                });
                match target {
                    Who::Player => {
                        self.give_player_effect_from(lp, effect, ticks, amplifier, cause)
                    }
                    Who::Mob(id) => {
                        if let Some(def) = sunrise_level::brewing::effect(effect) {
                            self.add_mob_effect(
                                lp,
                                id,
                                sunrise_level::effects::EffectInstance::from_def(
                                    def, ticks, amplifier,
                                ),
                                cause,
                            );
                        }
                    }
                }
            }
        }
        hurt
    }

    fn mob_event_knockback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Who,
        power: f64,
        [x, z]: [f64; 2],
        source: Damage,
        apply_blocking: Option<f32>,
    ) {
        match target {
            // Ram knockback checks blocking independently of the hurt call.
            Who::Player => self.mob_pushes_player(lp, power, x, z, source, apply_blocking),
            Who::Mob(id) => {
                let aim = self.attacker_aim(lp, source.attacker);
                let attack = self.attack_of_who(lp, source.attacker);
                let Some(key) = self.mob_key_by_id(lp, id) else {
                    return;
                };
                let plan =
                    self.prepare_knockback_credit(lp, id as i32, None, lp.pl.combat.0.attack());
                self.journal_living(lp, key);
                let hit_dim = lp.common.lv.dim();
                if let Some(mut base) = lp.common.lv.store.base(key).copied()
                    && let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
                    && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                {
                    let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                    m.attacker_aim = aim;
                    crate::game::entity_server::damage_level_at!(hit_dim; lp;
                        self,
                        &attack,
                        &mut credit,
                        None => level
                    );
                    m.knockback(&mut base, &mut synced, level, power, x, z, &source, 0.0);
                    m.attacker_aim = None;
                    drop(credit);
                    self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                }
            }
        }
    }

    /// Melee or ranged damage to another mob; whether the hit landed.
    pub fn mob_hits_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: u32,
        amount: f32,
        mut source: Damage,
    ) -> bool {
        if source.attacker_species.is_none()
            && let Some(Who::Mob(id)) = source.attacker
        {
            source.attacker_species = self
                .mob_object(lp, id)
                .map(|m| sunrise_sim::mobs::species::vanilla_id(m.species()));
        }
        let mut killed = false;
        let mut settle = false;
        let mut hurt = false;
        let mut infested = Vec::new();
        let mut sounds = Vec::new();
        let mut center = [0.0; 3];
        let catch_up = self.catch_up_countdowns(lp, source.attacker, target);
        let aim = self.attacker_aim(lp, source.attacker);
        // So `living_knockback` sees who hit and what they hold.
        let attack = self.attack_of_who(lp, source.attacker);
        let mut target_key = self.mob_key_by_id(lp, target);
        // One subscription decision for the hit's attacker loan.
        let listened = sunrise_sim::health::hit_host_listened();
        let attacker_key = match source.attacker {
            Some(Who::Mob(id)) if listened => self.mob_key_by_id(lp, id),
            _ => None,
        };
        let plan = self.prepare_knockback_credit(lp, target as i32, source.attacker, &attack);
        if let Some(tk) = target_key
            && let Some(mut base) = lp.common.lv.store.base(tk).copied()
            && let Some(mut t_synced) = lend_mob_synced(&lp.common.lv.store, tk)
            && lp.common.lv.bodies.mobs.contains(tk)
        {
            self.journal_living(lp, tk);
            let hit_dim = lp.common.lv.dim();
            let mut attacker = attacker_key
                .filter(|&ak| ak != tk)
                .and_then(|ak| Some((ak, lp.common.lv.store.base(ak).copied()?)))
                .filter(|&(ak, _)| lp.common.lv.bodies.mobs.contains(ak));
            let mut credit = plan.lend(tk, &mut lp.common.lv.bodies.living);
            let (t, lend) = match attacker.as_mut() {
                Some((ak, a_base)) => {
                    let a_synced = mob_synced_ref(&lp.common.lv.store, *ak);
                    let (t, a) = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_pair_mut(tk, *ak)
                        .expect("two different mobs");
                    (
                        t,
                        a_synced.and_then(|s| sunrise_sim::health::HitLend::mob(a, a_base, s)),
                    )
                }
                None => (
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(tk)
                        .expect("the target's body is present"),
                    listened
                        .then(|| {
                            sunrise_sim::health::HitLend::attacking_player(
                                lp.common.pl.player.as_deref_mut(),
                                attack.attacker,
                                &lp.common.pl.potion_effects,
                                acting_equipment!(lp.common.pl),
                            )
                        })
                        .flatten(),
                ),
            };
            let previous_invulnerable = t.invulnerable;
            let hit = t.damage_aimed(
                &mut base,
                &mut t_synced,
                crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                    self,
                    &attack,
                    &mut credit,
                    lend
                ),
                amount,
                source,
                aim,
            );
            drop(credit);
            self.settle_mob_row(lp, tk, Some(&base), Some(&t_synced));
            if let Some((ak, a_base)) = attacker {
                self.commit_base(lp, ak, &a_base);
            }
            let Some((tk, hit)) = self.complete_mob_hurt(lp, tk, hit) else {
                return false;
            };
            target_key = Some(tk);
            let lv = &mut lp.common.lv;
            if let Some((t, base)) = lv.bodies.mobs.get_mut(tk).zip(lv.store.base(tk)) {
                hurt = hit;
                // Squid.hurtServer can report false after its superclass accepted a lethal hit.
                settle = t.damage_completion.is_some() || t.has_protected_hurt();
                if hit && catch_up && t.invulnerable > previous_invulnerable {
                    t.hurt_time = (t.hurt_time - 1).max(0);
                    t.invulnerable = (t.invulnerable - 1).max(0);
                }
                if hit {
                    killed = mob_synced_ref(&lv.store, tk).is_some_and(|s| !s.alive());
                    // The hurt or death sound the mob raised.
                    center = t.center(base).components();
                    for event in std::mem::take(&mut t.outbox) {
                        match event {
                            MobEvent::Sound(s, _, volume, pitch) => sounds.push((s, volume, pitch)),
                            MobEvent::Infested { at, velocities } => {
                                infested.push((at, velocities))
                            }
                            other => {
                                // Left for the end of the tick.
                                t.outbox.push(other);
                            }
                        }
                    }
                }
            }
        }
        if let Some(key) = target_key {
            self.settle_villager_hurt(lp, key);
        }
        for (s, volume, pitch) in sounds {
            self.server_play_sound(&full_id(s), center, volume, pitch);
        }
        if settle && let Some(key) = target_key {
            self.finish_mob_damage_at(lp, key);
            killed &= lp.common.lv.bodies.mobs.contains(key)
                && mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| !s.alive());
        }
        for (at, velocities) in infested {
            self.spawn_infested(lp, at, velocities);
        }
        if hurt
            && let Some(Who::Mob(attacker)) = source.attacker
            && let Some((_, m, base)) = self.mob_and_base(lp, attacker)
            && m.species() == Species::Axolotl
        {
            let at = base.position().components();
            self.server_play_sound("minecraft:entity.axolotl.attack", at, 1.0, 1.0);
        }
        if killed && let Some(Who::Mob(killer)) = source.attacker {
            self.zombie_killed(lp, killer, target);
        }
        self.settle_mob_hurt(lp, target);
        hurt
    }
    /// `dropAllDeathLoot` through `mobs::drops`: the entity loot table from the
    /// world's random sequence, equipment by drop chance, species extras and
    /// the experience orbs, spawned in order.
    /// The UUID of the player `last_hurt_by_player` keeps: the guest on
    /// connection `conn` (None once they left), else the player in place
    /// (None on a server, which has none of its own).
    /// The entity id of the player `killer_uuid` names for `conn`.
    pub(in crate::game) fn player_entity_id_by_connection(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: Option<u32>,
    ) -> Option<i32> {
        match conn {
            Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                Some(self.server.lan.as_ref()?.hub.guest(conn)?.entity_id)
            }
            Some(_) => Some(self.own_entity_id(lp)),
            None if self.server.players.actor_conn().is_none() && lp.common.pl.player.is_some() => {
                Some(self.own_entity_id(lp))
            }
            None => None,
        }
    }
    /// The game's own player's uuid and entity id — the identity behind
    /// [`Self::player_view`], so a tick that lends no guest's view names its
    /// player (#1077). None where the view stands for nobody: no player of
    /// the game's own, a fake one, or a guest's turn acting in its place.
    pub(in crate::game::server_side) fn player_identity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<([i32; 4], u32)> {
        if self.server.players.actor_fake()
            || self.server.players.actor_uuid().is_some()
            || lp.common.pl.player.is_none()
        {
            return None;
        }
        let uuid = self.common.level.player_uuid?;
        let id = u32::try_from(lp.common.pl.player.as_ref()?.entity_id).ok()?;
        Some((uuid, id))
    }
    #[inline(always)]
    pub fn player_view(&self, lp: &crate::game::server_side::ServerTurn) -> Option<PlayerView> {
        self.player_view_body(lp)
    }

    #[expect(
        clippy::needless_arbitrary_self_type,
        reason = "Exclude the helper from replacement without forcing inlining"
    )]
    fn player_view_body(
        self: &Self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<PlayerView> {
        if self.server.players.actor_fake() {
            return None;
        }
        let p = lp.common.pl.player.as_ref()?;
        let w = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        Some(
            sunrise_gameplay::lan::mob_players::player_view_from_motion!(
                p,
                p.position,
                bounds,
                [
                    p.position.x,
                    p.position.y + f64::from(p.dimensions.eye_height),
                    p.position.z,
                ],
                lp.common.pl.armor,
                lp.common.pl.potion_effects,
                creative: lp.common.pl.creative || self.common.spectator(&lp.common),
                sneaking: self.server_acting_sneak(lp),
                look: view_vector(lp.common.pl.yaw, lp.common.pl.pitch),
                main_hand: self.common.held(&lp.common).map(|s| s.item.clone()),
                off_hand: lp.common.pl.offhand,
                spectator: self.common.spectator(&lp.common),
                gold_armor: self.wearing_gold(lp),
                hurt_by: self.player_hurt_by(lp),
                velocity: p.velocity,
                yaw: lp.common.pl.yaw,
                sprinting: p.sprinting,
                hero: lp
                    .common
                    .pl
                    .potion_effects
                    .get("hero_of_the_village")
                    .is_some(),
                uuid: self.acting_uuid(lp),
                remote: false,
                sleeping: lp.common.pl.sleeping.is_some(),
                sleep_timer: lp.common.pl.sleep_timer,
                vehicle_id: self.server_acting_vehicle_id(lp),
                vehicle_view: |id| self.mob_player_vehicle(lp, id),
            ),
        )
    }
    #[expect(
        clippy::needless_arbitrary_self_type,
        reason = "Exclude the helper from replacement without forcing inlining"
    )]
    pub(in crate::game) fn mob_player_vehicle(
        self: &Self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::mobs::Vehicle> {
        let lv = &lp.common.lv;
        let key = lv.store.by_id(mod_api::EntityId::new(id)?)?.entity_key()?;
        let base = lv.store.base(key)?;
        if lv.bodies.boats.contains(key) {
            // A boat's box: 1.375 wide and 0.5625 high around its position.
            let (at, w) = (base.position(), 0.6875);
            return Some(sunrise_sim::mobs::Vehicle {
                nautilus: false,
                bounds: Aabb::new(
                    Vec3::new(at.x - w, at.y, at.z - w),
                    Vec3::new(at.x + w, at.y + 0.5625, at.z + w),
                ),
                velocity: base.velocity,
            });
        }
        let m = lv.bodies.mobs.get(key)?;
        matches!(m.species(), Species::Nautilus | Species::ZombieNautilus).then(|| {
            sunrise_sim::mobs::Vehicle {
                nautilus: true,
                bounds: m.bounds(base),
                velocity: base.velocity,
            }
        })
    }
    pub(in crate::game) fn projectile_hit_landed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
        deferred: Option<&mut Option<LandedPlayerArrow>>,
    ) -> Result<()> {
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return Ok(());
        };
        let (shot, pos, vel) = (base.id.get(), base.position(), base.velocity);
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block {
            pos: block,
            at,
            face,
        } = hit
            && face != [0; 3]
        {
            self.projectile_block_impact(lp, &ProjectileHitter::of(p, pos), block, at, face)?;
            self.projectile_breaks_block(lp, shot, p, block);
        }
        lp.pl.combat.0.projectile_owner = match p.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        lp.pl.combat.0.projectile_direct = match hit {
            Hit::Entity {
                who: Who::Player, ..
            } => Some(self.target_name(lp, super::commands::Target::Projectile(shot))),
            _ => None,
        };
        let at = match hit {
            Hit::Entity { at, .. } | Hit::Block { at, .. } => at,
            Hit::None => return Ok(()),
        };
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block {
            pos: block, face, ..
        } = hit
            && face != [0; 3]
        {
            self.target_block_hit(lp, &ProjectileHitter::of(p, pos), block, at, face);
        }
        if let (
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. },
            Hit::Entity { who, at },
        ) = (&p.kind, hit)
        {
            return self.finish_arrow_step(lp, key, p.clone(), who, at, deferred);
        }
        let wind = matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        );
        // Projectile.hitTargetOrDeflectSelf: Breeze deflects every projectile except wind charges,
        // checked after ProjectileImpactEvent and guarded by lastDeflectedBy.
        if let Hit::Entity {
            who: Who::Mob(id),
            at,
        } = hit
            && !wind
            && self
                .mob_read_by_id(lp, id)
                .is_some_and(|r| r.synced.alive() && r.mob.species() == Species::Breeze)
        {
            let Some(mut flight) = self.projectile_flight(lp, key) else {
                return Ok(());
            };
            let mut deflected = p.clone();
            if deflected.deflect_by(
                &mut flight.vel,
                &mut flight.random,
                id,
                sunrise_sim::projectiles::Turn::Reverse,
                [1.0; 3],
            ) {
                let sound = LevelSound::new(
                    "minecraft:entity.breeze.deflect",
                    [at.x, at.y, at.z],
                    1.0,
                    1.0,
                )
                .in_source(SoundSource::Hostile);
                self.play_bound_sound(sound, id, None);
            }
            deflected.turn_bullet(flight.vel);
            self.commit_projectile_flight(
                lp,
                key,
                flight.pos,
                flight.vel,
                &flight.random,
                &deflected,
            );
            if deflected.arrow.is_some() {
                self.finish_arrow_hit(lp, key, deflected, EntityHit::Deflected);
            } else {
                let from = deflected.previous;
                self.common
                    .reinsert_continuing_projectile(&mut lp.common, key, deflected);
                self.entity_section_step(lp, shot, from.components(), pos.components());
            }
            return Ok(());
        }
        // Projectile.onHit: redirect any `#redirectable_projectile` before family onHitEntity.
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
        {
            let momentum = matches!(p.kind, ProjectileKind::ShulkerBullet { .. }).then_some(vel);
            self.redirect_projectile(
                lp,
                id,
                p.owner,
                p.owner_ref
                    .map(|o| sunrise_sim::lan::playerdata::uuid_ints(o.uuid())),
                p.guest,
                momentum,
            );
        }
        if let Hit::Entity {
            who: Who::Mob(id),
            at,
        } = hit
            && self.lan_projectile_hit(lp, key, p, id, at)
        {
            return Ok(());
        }
        if wind {
            return self.wind_charge_hit(lp, key, p, hit);
        }
        let atp = [at.x, at.y, at.z];
        // A wither skull's hit on a part or crystal goes through `wither_skull_hit` below.
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && self.is_special_target(lp, id)
            && !matches!(
                p.kind,
                ProjectileKind::WitherSkull { .. } | ProjectileKind::DragonFireball
            )
        {
            let resolved_owner = self.resolved_projectile_owner(lp, p.owner, p.guest);
            let damage_type = self.projectile_damage_type(lp, p);
            if matches!(p.kind, ProjectileKind::LlamaSpit) && resolved_owner.is_none() {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                return Ok(());
            }
            if p.arrow.is_some() {
                let mut trident = p.clone();
                let victim = self.entity_kind_for_who(lp, Who::Mob(id));
                let Some(mut flight) = self.projectile_flight(lp, key) else {
                    return Ok(());
                };
                let amount = self.shot_damage(
                    lp,
                    shot,
                    &mut trident,
                    victim.as_deref(),
                    Who::Mob(id),
                    &mut flight.random,
                );
                self.commit_projectile_random(lp, key, &flight.random);
                let outcome = self.special_arrow_hit(lp, key, &mut trident, id, amount);
                self.finish_arrow_hit(lp, key, trident, outcome);
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                return Ok(());
            }
            let amount = match p.kind {
                ProjectileKind::SmallFireball => 5.0,
                ProjectileKind::LargeFireball { .. } => 6.0,
                ProjectileKind::ShulkerBullet { .. } => 4.0,
                ProjectileKind::LlamaSpit => 1.0,
                ProjectileKind::Thrown(t) => t.damage,
                _ => 0.0,
            };
            let kind = match p.kind {
                ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                    sunrise_sim::mobs::DamageKind::Fireball
                }
                _ => sunrise_sim::mobs::DamageKind::Thrown,
            };
            let hit_special = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                game.hit_special_full(
                    lp,
                    id,
                    amount,
                    resolved_owner,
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
                self.with_attack(lp, attack, hit_special);
            } else {
                hit_special(self, lp);
            }
            if !matches!(
                p.kind,
                ProjectileKind::EnderPearl
                    | ProjectileKind::Egg
                    | ProjectileKind::Snowball
                    | ProjectileKind::Thrown(_)
                    | ProjectileKind::LargeFireball { .. }
            ) {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                if matches!(p.kind, ProjectileKind::ShulkerBullet { .. }) {
                    // ShulkerBullet.onHit calls destroy(), which posts ENTITY_DAMAGE at its position.
                    self.entity_event_by(
                        lp,
                        "minecraft:entity_damage",
                        pos.components(),
                        Some(super::commands::Target::Projectile(shot)),
                    );
                }
                return Ok(());
            }
        }
        let source_kind = self.common.projectile_damage_kind(p);
        let attacker_species = match p.owner {
            Some(Who::Mob(id)) => self
                .mob_object(lp, id)
                .map(|m| sunrise_sim::mobs::species::vanilla_id(m.species())),
            _ => None,
        };
        let source = Damage {
            kind: source_kind,
            attacker: p.owner,
            from: Some([p.previous.x, p.previous.y, p.previous.z]),
            attacker_species,
            direct: Some(p.entity_type()),
            // `SulfurCube.hurtServer` primes for a burning arrow-type direct entity (#6475).
            direct_on_fire: p.arrow.as_ref().is_some_and(|a| a.on_fire()),
        };
        let aim = self.attacker_aim(lp, source.attacker);
        match (&p.kind, hit) {
            (
                ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. },
                Hit::Block { pos, .. },
            ) => {
                let weapon = p
                    .arrow
                    .as_ref()
                    .and_then(|arrow| arrow.fired_from_weapon.as_ref());
                if let Some(weapon) = weapon {
                    let holder = match p.owner {
                        Some(Who::Mob(id)) => Some(id),
                        Some(Who::Player) => self
                            .player_entity_id_by_connection(lp, p.guest)
                            .map(|id| id as u32),
                        None => None,
                    };
                    self.hit_block_enchantment_effects(
                        lp,
                        weapon,
                        holder,
                        shot,
                        p.entity_type(),
                        at,
                        pos,
                    );
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
            }
            (ProjectileKind::Snowball, hit) => {
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.mob_hits_player(
                        lp,
                        0.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:thrown",
                    );
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && let Some(blaze) = self
                        .mob_object(lp, id)
                        .map(|m| m.species() == Species::Blaze)
                {
                    // Snowball.onHitEntity: 3 damage to blazes, 0 otherwise.
                    let amount = if blaze { 3.0 } else { 0.0 };
                    if self.damage_projectile_with_weapon(lp, shot, p, id, amount, source, aim) {
                        self.thrown_hurt_mob(lp, key, p, id, "minecraft:snowball", amount);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    let info = ProjectileHitInfo::from_projectile(
                        &base,
                        p,
                        self.projectile_damage_type(lp, p),
                        0.0,
                        None,
                    );
                    let _ = self.projectile_hurts_non_mob(lp, &info, id);
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.thrown_break_event(lp, shot, atp);
            }
            // a mod's copy of Snowball: its damage to anything it hits.
            (ProjectileKind::Thrown(t), hit) => {
                match hit {
                    Hit::Entity {
                        who: Who::Mob(id), ..
                    } => {
                        if self.mob_object(lp, id).is_some() {
                            // LivingEntity.hurtServer: PLAYER_HURT_ENTITY.
                            if self.damage_projectile_with_weapon(
                                lp, shot, p, id, t.damage, source, aim,
                            ) && p.owner == Some(Who::Player)
                                && let Some(victim) = self
                                    .mob_key_by_id(lp, id)
                                    .and_then(|k| self.mob_view(lp, k))
                            {
                                let direct = sunrise_sim::advancements::EntityView {
                                    kind: t.id.into(),
                                    position: pos.components(),
                                    ..Default::default()
                                };
                                self.player_hit(
                                    lp,
                                    &victim,
                                    "minecraft:thrown",
                                    Some(direct),
                                    t.damage,
                                );
                            }
                        } else {
                            let info = ProjectileHitInfo::from_projectile(
                                &base,
                                p,
                                self.projectile_damage_type(lp, p),
                                t.damage,
                                None,
                            );
                            let _ = self.projectile_hurts_non_mob(lp, &info, id);
                        }
                    }
                    // Player.hurtServer observes invulnerability before refusing 0 damage.
                    Hit::Entity {
                        who: Who::Player, ..
                    } => {
                        let from = [p.previous.x, p.previous.y, p.previous.z];
                        self.mob_hits_player(lp, t.damage, from, "minecraft:thrown");
                    }
                    _ => {}
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.thrown_break_event(lp, shot, atp);
            }
            (ProjectileKind::Egg, hit) => {
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.mob_hits_player(
                        lp,
                        0.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:thrown",
                    );
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && self.mob_object(lp, id).is_some()
                {
                    if self.damage_projectile_with_weapon(lp, shot, p, id, 0.0, source, aim) {
                        self.thrown_hurt_mob(lp, key, p, id, "minecraft:egg", 0.0);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    let info = ProjectileHitInfo::from_projectile(
                        &base,
                        p,
                        self.projectile_damage_type(lp, p),
                        0.0,
                        None,
                    );
                    let _ = self.projectile_hurts_non_mob(lp, &info, id);
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                // ThrownEgg.onHit: 1/8 chance of a chick, 1/32 of four.
                if lp
                    .common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(8)
                    .unwrap_or(1)
                    == 0
                {
                    let n = if lp
                        .common
                        .lv
                        .world
                        .random
                        .get_mut()
                        .next_int_bound(32)
                        .unwrap_or(1)
                        == 0
                    {
                        4
                    } else {
                        1
                    };
                    let chicken_variant = p
                        .egg_variant
                        .as_deref()
                        .and_then(|id| self.world_variants().chicken.lookup(id))
                        .or_else(|| {
                            self.world_variants()
                                .chicken
                                .default_or_any("minecraft:temperate")
                        });
                    for _ in 0..n {
                        if let Some(id) = self.spawn_mob_raw(lp, "minecraft:chicken", atp, true)
                            && let Some(key) = self.mob_key_by_id(lp, id)
                        {
                            self.with_mob_turn(lp, key, |t| {
                                t.mob.extra.age = -24000;
                                if let (Some(v), Some(species)) =
                                    (chicken_variant, t.synced.species_mut())
                                {
                                    species.set_chicken_variant(v);
                                }
                            });
                            self.lan_add_joined(lp, key);
                        }
                    }
                }
                self.thrown_break_event(lp, shot, atp);
            }
            (ProjectileKind::EnderPearl, hit) => {
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.mob_hits_player(
                        lp,
                        0.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:thrown",
                    );
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && self.mob_object(lp, id).is_some()
                {
                    if self.damage_projectile_with_weapon(lp, shot, p, id, 0.0, source, aim) {
                        self.thrown_hurt_mob(lp, key, p, id, "minecraft:ender_pearl", 0.0);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    let info = ProjectileHitInfo::from_projectile(
                        &base,
                        p,
                        self.projectile_damage_type(lp, p),
                        0.0,
                        None,
                    );
                    let _ = self.projectile_hurts_non_mob(lp, &info, id);
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                let mut to = p.previous;
                let mut damage = 5.0;
                let mut cancel = false;
                if p.owner == Some(Who::Player)
                    && let Some(from) = lp.common.pl.player.as_ref().map(|pl| pl.position)
                    && let Some(owner) = self.acting_player_entity(lp)
                {
                    let dimension = lp.common.lv.dim();
                    let target;
                    (target, damage, cancel) =
                        self.native_pearl_teleport(lp, owner, shot, from, to, damage, hit);
                    cancel |= lp.common.lv.dim() != dimension
                        || lp
                            .common
                            .pl
                            .player
                            .as_ref()
                            .is_none_or(|pl| pl.position != from)
                        || self.acting_player_entity(lp) != Some(owner);
                    if target.iter().all(|v| v.is_finite()) {
                        to = Vec3::new(target[0], target[1], target[2]);
                    }
                }
                let taken = lp.common.pl.player.as_ref().is_some_and(|pl| {
                    sunrise_sim::projectiles::owner_can_take_pearl(
                        !pl.health.dead_or_dying(),
                        lp.common.pl.sleeping.is_some(),
                    )
                });
                if p.owner == Some(Who::Player) && taken && !cancel {
                    if lp.common.lv.world.random.get_mut().next_float() < 0.05
                        && self
                            .common
                            .ui
                            .rules
                            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MONSTERS)
                        && self.common.ui.difficulty != 0
                        && let Some(pl) = lp.common.pl.player.as_ref()
                    {
                        let from = pl.position;
                        if let Some(id) = self.spawn_mob_raw(
                            lp,
                            "minecraft:endermite",
                            [from.x, from.y, from.z],
                            false,
                        ) && let Some(key) = self.mob_key_by_id(lp, id)
                        {
                            self.lan_add_joined(lp, key);
                        }
                    }
                    section_steps::teleport_player(lp, self, to);
                    self.hurt_player_by(lp, "minecraft:ender_pearl", damage);
                    self.server_play_sound(
                        "minecraft:entity.player.teleport",
                        [to.x, to.y, to.z],
                        1.0,
                        1.0,
                    );
                }
                if let Some(Who::Mob(id)) = p.owner {
                    self.mob_pearl_teleport(lp, shot, p, id, hit);
                }
            }
            (ProjectileKind::SmallFireball, hit) => {
                match hit {
                    Hit::Entity { who, .. } => match who {
                        Who::Player => {
                            // SmallFireball.onHitEntity: ignite and restore on refusal.
                            let remaining = lp.common.pl.player.as_ref().map(|p| p.fire_ticks);
                            if let Some(p) = lp.common.pl.player.as_mut() {
                                p.ignite_for_ticks(100)?;
                            }
                            let hurt = self.mob_hits_player(
                                lp,
                                5.0,
                                [p.previous.x, p.previous.y, p.previous.z],
                                self.projectile_damage_type(lp, p),
                            );
                            if hurt {
                                self.shot_post_attack(lp, shot, p, who, "minecraft:fireball");
                            } else if let Some(remaining) = remaining
                                && let Some(pl) = lp.common.pl.player.as_mut()
                            {
                                pl.set_remaining_fire_ticks(remaining);
                            }
                        }
                        Who::Mob(id) => {
                            if let Some(mk) = self.mob_key_by_id(lp, id)
                                && let Some(remaining) = self.with_mob_turn(lp, mk, |t| {
                                    let remaining = t.fire_ticks();
                                    if !t.mob.fire_immune() {
                                        t.mob.ignite_for_ticks(t.base, t.synced, 100);
                                    }
                                    remaining
                                })
                            {
                                if self.damage_projectile_with_weapon(
                                    lp, shot, p, id, 5.0, source, aim,
                                ) {
                                    self.shot_post_attack(lp, shot, p, who, "minecraft:fireball");
                                } else if lp.common.lv.store.is_live(mk)
                                    && lp.common.lv.bodies.mobs.contains(mk)
                                    && let Some((mut actor, _)) = self.edit_server(lp).turn_view(mk)
                                {
                                    actor.set_fire_ticks(remaining);
                                }
                            } else {
                                let info = ProjectileHitInfo::from_projectile(
                                    &base,
                                    p,
                                    self.projectile_damage_type(lp, p),
                                    5.0,
                                    Some(5.0),
                                );
                                let _ = self.projectile_hurts_non_mob(lp, &info, id);
                            }
                        }
                    },
                    Hit::Block { pos, face, .. } => {
                        // SmallFireball.onHitBlock: ignite the empty adjacent block.
                        let fire = [pos[0] + face[0], pos[1] + face[1], pos[2] + face[2]];
                        let may = match p.owner {
                            Some(Who::Mob(owner)) => self.can_entity_grief(lp, Some(owner)),
                            _ => true,
                        };
                        if may
                            && self
                                .common
                                .res
                                .facts()
                                .is_air(lp.common.lv.world.block(fire[0], fire[1], fire[2]))
                        {
                            let at = BlockPos::new(fire[0], fire[1], fire[2]);
                            let state = self.with_level(lp, |b, level, ticks| {
                                b.fire_state_for(level, ticks, at)
                            });
                            self.level_set(lp, fire, state)?;
                        }
                    }
                    Hit::None => {}
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
            }
            (ProjectileKind::LargeFireball { power }, hit) => {
                let owner = match p.owner {
                    Some(Who::Mob(id)) => Some(id),
                    _ => None,
                };
                if let Hit::Entity { who, .. } = hit {
                    let dmg_type = self.projectile_damage_type(lp, p);
                    match who {
                        Who::Player => {
                            self.mob_hits_player(
                                lp,
                                6.0,
                                [p.previous.x, p.previous.y, p.previous.z],
                                dmg_type,
                            );
                            self.shot_post_attack(lp, shot, p, who, "minecraft:fireball");
                        }
                        Who::Mob(id) => {
                            if self.mob_object(lp, id).is_some() {
                                self.damage_projectile_with_weapon(
                                    lp, shot, p, id, 6.0, source, aim,
                                );
                                self.shot_post_attack(lp, shot, p, who, "minecraft:fireball");
                            } else {
                                let info = ProjectileHitInfo::from_projectile(
                                    &base, p, dmg_type, 6.0, None,
                                );
                                let _ = self.projectile_hurts_non_mob(lp, &info, id);
                                // LargeFireball.onHitEntity runs doPostAttackEffects unconditionally.
                                self.shot_post_attack(lp, shot, p, who, "minecraft:fireball");
                            }
                        }
                    }
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                lp.pl.combat.0.explosion_owner = owner;
                lp.pl.combat.0.explosion_in_water = p.touching_water;
                self.set_blast_by_player(lp, p.owner == Some(Who::Player));
                let fire = self.large_fireball_fire(lp, p.owner, p.guest);
                lp.pl.combat.0.explosion_direct = Some((shot, p.entity_type()));
                let result = self.explode_mob(
                    lp,
                    atp,
                    *power as f32,
                    fire,
                    super::explosion::ExplosionSource::default()
                        .with_silence(self.entity_silent(lp, shot))
                        .with_entity(
                            shot,
                            "minecraft:fireball",
                            sunrise_sim::health::DirectEntity::LargeFireball,
                        ),
                );
                lp.pl.combat.0.explosion_direct = None;
                self.set_blast_by_player(lp, false);
                lp.pl.combat.0.explosion_owner = None;
                lp.pl.combat.0.explosion_in_water = false;
                result?;
            }
            (ProjectileKind::Potion(..) | ProjectileKind::ExperienceBottle, hit) => {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.potion_impact(lp, key, p, at, hit);
            }
            // LlamaSpit.onHitEntity hurts only when the resolved owner is a live LivingEntity.
            (ProjectileKind::LlamaSpit, Hit::Entity { .. })
                if self
                    .resolved_projectile_owner(lp, p.owner, p.guest)
                    .is_none() =>
            {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
            }
            (ProjectileKind::LlamaSpit, Hit::Entity { who, .. }) => {
                match who {
                    Who::Player => {
                        if self.mob_hits_player(
                            lp,
                            1.0,
                            [p.previous.x, p.previous.y, p.previous.z],
                            "minecraft:spit",
                        ) {
                            self.shot_post_attack(lp, shot, p, who, "minecraft:spit");
                        }
                    }
                    Who::Mob(id) => {
                        if self.mob_object(lp, id).is_some() {
                            if self.damage_projectile_with_weapon(lp, shot, p, id, 1.0, source, aim)
                            {
                                self.shot_post_attack(lp, shot, p, who, "minecraft:spit");
                            }
                        } else {
                            let info = ProjectileHitInfo::from_projectile(
                                &base,
                                p,
                                self.projectile_damage_type(lp, p),
                                1.0,
                                None,
                            );
                            let _ = self.projectile_hurts_non_mob(lp, &info, id);
                        }
                    }
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
            }
            // ShulkerBullet.onHitEntity: 4 damage, then levitation for 10 s.
            (ProjectileKind::ShulkerBullet { .. }, Hit::Entity { who, .. }) => {
                let effect_source = match p.owner {
                    Some(Who::Mob(id)) => self.entity(lp, id),
                    Some(Who::Player) => lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .and_then(|player| self.entity(lp, player.entity_id as u32)),
                    None => None,
                }
                .or_else(|| self.entity(lp, shot));
                match who {
                    Who::Player => {
                        if self.mob_hits_player(
                            lp,
                            4.0,
                            [p.previous.x, p.previous.y, p.previous.z],
                            "minecraft:mob_projectile",
                        ) {
                            self.shot_post_attack(lp, shot, p, who, "minecraft:mob_projectile");
                            self.give_player_effect_from(
                                lp,
                                "minecraft:levitation",
                                200,
                                0,
                                effect_source,
                            );
                        }
                    }
                    Who::Mob(id) => {
                        if let Some(mk) = self.mob_key_by_id(lp, id)
                            && lp.common.lv.bodies.mobs.contains(mk)
                        {
                            if self.damage_projectile_with_weapon(lp, shot, p, id, 4.0, source, aim)
                            {
                                if lp.common.lv.store.is_live(mk)
                                    && let Some(m) = lp.common.lv.bodies.mobs.get_mut(mk)
                                {
                                    sunrise_sim::mobs::shulker::hit_by_bullet(m);
                                }
                                self.settle_hurt_teleports(lp)?;
                                self.shot_post_attack(lp, shot, p, who, "minecraft:mob_projectile");
                                if lp.common.lv.store.is_live(mk)
                                    && lp.common.lv.bodies.mobs.contains(mk)
                                {
                                    self.add_mob_effect(
                                        lp,
                                        id,
                                        sunrise_level::effects::EffectInstance::new(
                                            "levitation",
                                            200,
                                            0,
                                        ),
                                        effect_source,
                                    );
                                }
                            }
                        } else {
                            let info = ProjectileHitInfo::from_projectile(
                                &base,
                                p,
                                self.projectile_damage_type(lp, p),
                                4.0,
                                None,
                            );
                            let _ = self.projectile_hurts_non_mob(lp, &info, id);
                        }
                    }
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.entity_event_by(
                    lp,
                    "minecraft:entity_damage",
                    pos.components(),
                    Some(super::commands::Target::Projectile(shot)),
                );
            }
            (ProjectileKind::DragonFireball, _) => {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.dragon_fireball_on_hit(lp, at);
            }
            (ProjectileKind::WitherSkull { .. }, hit) => {
                self.wither_skull_hit(lp, key, p, hit, atp)?;
            }
            (ProjectileKind::ShulkerBullet { .. }, Hit::Block { .. }) => {
                self.server_play_sound("minecraft:entity.shulker_bullet.hit", atp, 1.0, 1.0);
                if let Some(ty) =
                    sunrise_level::particle_options::ParticleType::from_name("explosion")
                {
                    for _ in 0..2 {
                        let r = lp.common.lv.world.random.get_mut();
                        let at = [
                            atp[0] + r.next_gaussian() * 0.2,
                            atp[1] + r.next_gaussian() * 0.2,
                            atp[2] + r.next_gaussian() * 0.2,
                        ];
                        self.server_particle_at(
                            lp,
                            sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                            at,
                            [0.0; 3],
                        );
                    }
                }
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
                self.entity_event_by(
                    lp,
                    "minecraft:entity_damage",
                    pos.components(),
                    Some(super::commands::Target::Projectile(shot)),
                );
            }
            _ => {
                self.projectile_hit_landed_event(lp, shot, p.owner, hit);
            }
        }
        Ok(())
    }
    /// Dispatch with the projectile's actual owner context, including a guest shooter.
    pub(in crate::game) fn projectile_shoot_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        if let Some(conn) = guest.filter(|conn| self.server.players.actor_conn() != Some(*conn)) {
            let dispatched = self
                .as_player(lp, conn, |g, lp| {
                    g.projectile_event(lp, "minecraft:projectile_shoot", owner, at);
                })
                .is_some();
            // An owner who left cannot resolve to the host. The event
            // still occurs, with no resolved owner (Projectile.getOwner).
            if !dispatched {
                self.projectile_event(lp, "minecraft:projectile_shoot", None, at);
            }
        } else {
            self.projectile_event(lp, "minecraft:projectile_shoot", owner, at);
        }
    }
    /// Remember the acting player for a mob's `lastHurtByPlayer`.
    pub fn remember_mob_player_credit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: u32,
    ) {
        if let Some(key) = sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
            &lp.common.lv.store,
            victim,
        ) && let Some(uuid) = self.player_uuid_of(lp, self.server.players.actor_conn())
        {
            self.set_living_credit(
                lp,
                key,
                Some(PlayerCredit(sunrise_sim::lan::playerdata::ints_uuid(uuid))),
            );
        }
    }
    /// Resolve `EntityReference.getEntity` across levels. None inside means
    /// the player in place; Some is a guest connection.
    pub fn resolve_player_credit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        credit: PlayerCredit,
    ) -> Option<Option<u32>> {
        crate::game::server_side::entity_server::player_resolver!(lp; self)
            .resolve(credit.0)
            .map(|guest| guest.or(self.server.players.actor_conn()))
    }
    /// `LivingEntity.resolvePlayerResponsibleForDamage` after `source` hurt a mob, through the
    /// hit's credit loan (a tame wolf's hit is its owner's; an ownerless tame wolf clears it):
    /// what an accepted hit's site commits, for tests that set up the credit without a hit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn resolve_player_responsible(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: u32,
        source: Damage,
    ) {
        if !matches!(source.attacker, Some(Who::Mob(_))) {
            return;
        }
        let plan = self.prepare_knockback_credit(
            lp,
            victim as i32,
            source.attacker,
            lp.pl.combat.0.attack(),
        );
        if let Some(key) = self.mob_key_by_id(lp, victim) {
            self.journal_living(lp, key);
            let lv = &mut lp.common.lv;
            if let (Some(mob), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key)) {
                let mut credit = plan.lend(key, &mut lv.bodies.living);
                sunrise_sim::health::KnockbackCredit::accepted_mob_hit(&mut credit, mob, base);
            }
        }
    }
    /// `AgeableMob.setAgeLocked`: a golden dandelion on mob `key` flips its
    /// age lock (a tadpole's or an ageable mob's own `setAgeLockedData`) and is
    /// used up; a locked mob stays (`setPersistenceRequired`), and the lock's
    /// use or unuse sound plays at its block for everyone near.
    pub(in crate::game) fn set_age_locked(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let toggled = self.with_mob_turn(lp, key, |t| {
            if t.mob.species() == Species::Tadpole {
                sunrise_sim::mobs::aquatic::set_age_locked_data(t.mob, t.synced);
            } else {
                sunrise_sim::mobs::ai::set_age_locked_data(t.mob, t.base, t.synced);
            }
        });
        if toggled.is_none() {
            return;
        }
        self.consume_held(lp);
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let locked = mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.age_locked());
        if locked {
            m.persistent = true;
        }
        let Some(feet) = lp.common.lv.store.base(key).map(|b| b.position()) else {
            return;
        };
        // Level.playSound(null, blockPosition, ..): the middle of the block.
        let at = [
            feet.x.floor() + 0.5,
            feet.y.floor() + 0.5,
            feet.z.floor() + 0.5,
        ];
        self.mark_mob_chunk(lp, key);
        let sound = if locked {
            "minecraft:item.golden_dandelion.use"
        } else {
            "minecraft:item.golden_dandelion.unuse"
        };
        self.server_play_sound(sound, at, 1.0, 1.0);
    }
    /// Throwables and spawn eggs (SnowballItem/EggItem/EnderpearlItem/SpawnEggItem.use).
    pub(in crate::game::server_side) fn throw_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> Result<bool> {
        let item = &*stack.item;
        let kind = match item {
            "minecraft:snowball" => ProjectileKind::Snowball,
            "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => ProjectileKind::Egg,
            "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
            "minecraft:wind_charge" => {
                let thrown = self.throw_wind_charge(lp, stack)?;
                if thrown {
                    self.apply_use_cooldown(lp, stack);
                }
                return Ok(thrown);
            }
            _ if self.is_spawn_egg(stack) => return self.use_spawn_egg(lp, stack),
            _ => match sunrise_sim::projectiles::thrown_by_item(item) {
                Some(t) => ProjectileKind::Thrown(t),
                None => return Ok(false),
            },
        };
        let Some(eye) = self.common.eye_position(&lp.common) else {
            return Ok(false);
        };
        let Some(p) = lp.common.pl.player.as_ref() else {
            return Ok(false);
        };
        // Projectile.shootFromRotation adds getKnownMovement: what the thrower last moved.
        let on_ground = p.ground.on_ground;
        let velocity = self.known_player_movement(lp);
        let start = Vec3::new(eye[0], eye[1] - 0.1, eye[2]);
        let mut proj = Projectile::new(kind.clone(), start, Some(Who::Player));
        proj.set_thrown_item(Some(stack.clone()));
        let mut own = sunrise_sim::save::Constructed::fresh();
        let mut thrown = Vec3::ZERO;
        proj.shoot_from_rotation(
            &mut thrown,
            &mut own.random,
            lp.common.pl.pitch,
            lp.common.pl.yaw,
            0.0,
            1.5,
            1.0,
            velocity,
            on_ground,
        );
        self.spawn_projectile(lp, proj, thrown, own, stack);
        // SnowballItem.use / EggItem.use / EnderpearlItem.use: awardStat(ITEM_USED).
        self.award_stat(lp, "used", item, 1);
        // ItemStack.use's applyAfterUseComponentSideEffects: the pearl's
        // second is the `use_cooldown` component, as for any thrown item.
        self.apply_use_cooldown(lp, stack);
        let sound = match kind {
            ProjectileKind::Snowball | ProjectileKind::Thrown(_) => {
                "minecraft:entity.snowball.throw"
            }
            ProjectileKind::Egg => "minecraft:entity.egg.throw",
            _ => "minecraft:entity.ender_pearl.throw",
        };
        let pitch = 0.4 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 0.8);
        self.server_play_sound(sound, eye, 0.5, pitch);
        self.swing_arm(lp);
        self.consume_held(lp);
        if kind == ProjectileKind::Egg
            && let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            )
        {
            self.native_player_egg_throw(lp, player, &name);
        }
        Ok(true)
    }
    /// The entity phase of `tick_creatures`: every mob's tick, deaths, and the
    /// projectiles and effects that follow from them.
    pub fn tick_creature_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        self.server.ordered.begin_creature_pass();
        lp.lv.advance_tick_pass(&mut lp.common.lv.bodies);
        let mut laps = sunrise_level::spans::laps();
        let primable = self.sulfur_cubes_adopted_explosive(lp);
        let mut keys = std::mem::take(&mut self.server.ordered.mob_keys_scratch);
        keys.clear();
        keys.extend(lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
        let listed = self.entity_tick_listed_area(lp);
        let mut players = self.server.level_players_scratch.take();
        self.fill_level_players(lp, &mut players);
        let nearest = crate::game::server_side::natural_spawning::NearestPlayers::new(&players);
        let mut walked = Ok(());
        for &key in &keys {
            let in_list = lp.common.lv.store.base(key).is_some_and(|b| {
                let at = b.position();
                listed(at.x.floor() as i32, at.z.floor() as i32)
            });
            if !in_list {
                continue;
            }
            self.mob_check_despawn_listed(lp, key, &nearest, &listed);
            if lp
                .common
                .lv
                .store
                .base(key)
                .is_some_and(|b| !b.is_removed())
                && let Err(e) = self.tick_mob_body(lp, key)
            {
                walked = Err(e);
                break;
            }
        }
        keys.clear();
        self.server.ordered.mob_keys_scratch = keys;
        self.server.ordered.end_walk();
        drop(nearest);
        players.clear();
        self.server.level_players_scratch.set(players);
        walked?;
        laps.lap("creature_ticks");
        self.tick_skeleton_traps(lp);
        self.villager_item_sense(lp);
        self.villager_pickups(lp);
        laps.lap("creature_villagers");
        self.deliver_pending_mob_actions(lp)?;
        self.finish_creature_entities(lp, &mut laps, &primable)
    }
    /// `Mob.checkDespawn` for mob `key` before its turn, reusing the caller's listed-area test.
    pub(in crate::game) fn mob_check_despawn_listed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        nearest: &crate::game::server_side::natural_spawning::NearestPlayers<'_>,
        listed: &impl Fn(i32, i32) -> bool,
    ) {
        let Some(base) = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())
            .copied()
        else {
            return;
        };
        let at = base.position();
        if !listed(at.x.floor() as i32, at.z.floor() as i32) {
            return;
        }
        let id = base.id.get();
        let nearest_player = nearest.nearest(at.x, at.y, at.z).map(|p| p.position);
        let kept = if mod_api::__private::listened(mod_api::HookId::MobDespawn) {
            self.mob_despawn_through_hook(lp, key, base, nearest_player)
        } else {
            self.mob_despawn_in_place(lp, key, &base, nearest_player)
        };
        if kept {
            return;
        }
        #[cfg(feature = "state-digest")]
        {
            if let Some(m) = lp.common.lv.bodies.mobs.get(key) {
                crate::game::record_departure!(
                    lp.common.lv.dim(),
                    id,
                    crate::game::native_hooks::mob_kind(m),
                    Some("discarded")
                );
            }
        }
        self.clear_living_died(lp, id);
        self.remove_mob_row(lp, key, sunrise_sim::store::base::RemovalReason::Discarded);
    }
    /// The listened `MobDespawn` path: the mob leaves its column so the hook and the check see the full world.
    fn mob_despawn_through_hook(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut base: EntityBase,
        nearest_player: Option<Vec3>,
    ) -> bool {
        let Some(mut m) = lp.common.lv.bodies.mobs.remove(key) else {
            return true;
        };
        let entity_id = base.id;
        let kept = {
            let at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let mut world = at.mob_world_base(&[]);
            world.nearest_player = nearest_player;
            let mut result = mod_api::Despawn::default();
            if !matches!(m.species(), Species::Wither | Species::Mannequin)
                && let Some(epoch) = self.common.native_lifecycle.epoch()
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
            {
                let kind = Arc::clone(&m.kind);
                let feet = base.position().components();
                self.native_mob_despawn_in_tick(
                    lp,
                    &mut m,
                    &mut base,
                    synced,
                    &world,
                    lp.common.lv.dim().id(),
                    mod_api::MobRef::new(mod_api::EntityRef::new(
                        epoch,
                        entity_id,
                        mod_api::Incarnation::ENTITY,
                    )),
                    &kind.id,
                    feet,
                    &mut result,
                );
            }
            m.despawn = result;
            let kept = mob_synced_ref(&lp.common.lv.store, key).is_none_or(|synced| {
                sunrise_sim::mobs::ai::despawn_check(&mut m, &base, synced, &world)
            });
            m.despawn = mod_api::Despawn::default();
            kept
        };
        lp.common.lv.bodies.mobs.insert(key, m);
        self.server.ordered.invalidate_all();
        kept
    }
    /// The unheard `MobDespawn` path: vanilla's check on the mob where it stands, over the walk's shared world inputs.
    fn mob_despawn_in_place(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        base: &EntityBase,
        nearest_player: Option<Vec3>,
    ) -> bool {
        self.ensure_walk_mob_world_inputs(lp);
        let inputs = self
            .server
            .ordered
            .world_inputs
            .as_ref()
            .expect("walk mob world inputs");
        let dimension_type = self.dimension_type(lp);
        let environment = self.dim_environment(lp);
        let side = DespawnSide(&self.common.health_resources.damage);
        let rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
            lp.common.lv.store.view(),
            self.server.levels.0.directory(),
            &self.server.players,
        )
        .with_known_key(base.id.get(), lp.common.lv.store.instance(), key);
        let world = MobWorld {
            mob_maps: self.mob_maps(),
            professions: self.stations().professions.as_ref(),
            trading_players: None,
            loop_context: &self.common.loop_context,
            side: &side,
            variant_tables: Some(self.world_variants()),
            world: &lp.common.lv.world,
            registry: self.common.pack.assets.registry,
            facts: self.common.res.facts(),
            fluid_tables: &self.common.motion.fluids,
            attributes: self.common.motion.attributes(),
            movement: &self.common.motion.blocks,
            collision: self.common.collision,
            suffocation: self.level_suffocation(),
            data: self.common.res.mob_data(),
            player: None,
            player_selection: None,
            player_identity: None,
            controlling_player_movement: None,
            nearest_player,
            others: &[],
            passenger_objects: &[],
            rides: &rides,
            live_mobs: None,
            dragon: inputs.dragon,
            armor_stands: None,
            leash_boats: &[],
            others_grid: None,
            others_index: None,
            others_villagers: None,
            others_solid: None,
            daylight: inputs.daylight,
            monsters_burn: inputs.monsters_burn,
            env: sunrise_sim::mobs::world::MobEnv {
                sky_darken: inputs.sky_darken,
                bees_stay_in_hive: inputs.bees_stay_in_hive,
                inputs: Some(sunrise_sim::mobs::world::EnvInputs {
                    environment,
                    rain: inputs.rain,
                    thunder: inputs.thunder,
                    clocks: inputs.clocks.clone(),
                    dim: dimension_type,
                    biome_zoom: Some(inputs.biome_zoom),
                }),
            },
            game_time: inputs.game_time,
            day_time: inputs.day_time,
            raining: inputs.raining,
            thundering: inputs.thundering,
            level: inputs.level,
            block_tags: &self.items().block_tags,
            block_tag_flags: self.items().block_tag_flags.bits(),
            landing: &self.common.motion.landing,
            biomes: world_biomes!(self.common),
            mob_griefing: inputs.mob_griefing,
            universal_anger: inputs.universal_anger,
            pvp: inputs.pvp,
            mob_drops: inputs.mob_drops,
            max_entity_cramming: inputs.max_entity_cramming,
            difficulty: inputs.default_difficulty,
            dimension_type,
            world_seed: inputs.world_seed,
            sea_level: inputs.sea_level,
            teams: sunrise_sim::mobs::teams::TeamsView {
                board: &self.common.score.board,
                actors: &sunrise_sim::mobs::teams::NoActors,
            },
            items: Some(self.items()),
            tags: self
                .server
                .world_tables
                .0
                .as_ref()
                .map(|t| &**t.tag_generation()),
            lid_openers: &lp.lv.lid_openers,
            mod_effects: None,
            mob_hooks: None,
            goal_host: None,
            asks_animal_tame: inputs.asks_animal_tame,
            asks_living_destroy_block: inputs.asks_living_destroy_block,
            asks_baby_spawn: inputs.asks_baby_spawn,
            who_lookup: None,
            border: Some(lp.common.lv.border.geometry()),
            section_writer: None,
            chunk_cursor: None,
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return true;
        };
        m.despawn = mod_api::Despawn::default();
        let kept = mob_synced_ref(&lp.common.lv.store, key)
            .is_none_or(|synced| sunrise_sim::mobs::ai::despawn_check(m, base, synced, &world));
        m.despawn = mod_api::Despawn::default();
        kept
    }
    /// Builds the walk's shared `MobWorld` inputs once per creature pass and again after each invalidation.
    pub(in crate::game) fn ensure_walk_mob_world_inputs(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if !self.server.ordered.world_inputs_dirty && self.server.ordered.world_inputs.is_some() {
            return;
        }
        lp.common.lv.world.enable_path_type_cache();
        let levels = self.weather_levels(lp, 1.0);
        let (raining, thundering) = sunrise_level::world::weather_flags(levels);
        let environment = self.dim_environment(lp);
        let dimension_type = self.dimension_type(lp);
        let clocks = self.common.ui.clocks.loot_values();
        let clock = |name: &str| clocks.total_by_name(name).unwrap_or(0);
        let monsters_burn = sunrise_sim::mobs::world::dimension_bool(
            environment,
            &sunrise_sim::mobs::world::MONSTERS_BURN,
            levels,
            &clock,
        );
        let bees_stay_in_hive = sunrise_sim::mobs::world::dimension_bool(
            environment,
            &sunrise_sim::mobs::world::BEES_STAY_IN_HIVE,
            levels,
            &clock,
        );
        let sky_darken = self.sky_darken(lp);
        let daylight = !dimension_type.has_fixed_time && sky_darken < 4;
        let authoritative = self.native_authoritative();
        let hooks = self.common.creatures.mob_hook_mask();
        let default_difficulty = self.common.local_difficulty(
            &lp.common,
            self.level_players_iter(lp)
                .next()
                .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]),
        );
        let rules = &self.common.ui.rules;
        let inputs = crate::game::ordered_tick::WalkMobWorldInputs {
            rain: levels.0,
            thunder: levels.1,
            raining,
            thundering,
            monsters_burn,
            bees_stay_in_hive,
            sky_darken,
            daylight,
            game_time: self.common.level_data.game_time,
            day_time: self.common.day_time(&lp.common.lv),
            level: sunrise_core::LevelKey::builtin_or_overworld(lp.common.lv.dim().id()),
            sea_level: lp.common.lv.dim().sea_level(),
            world_seed: self.common.level.seed,
            biome_zoom: lp.lv.streaming.biome_zoom,
            mob_griefing: rules.bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING),
            universal_anger: rules.bool_at(sunrise_game_data::gamerules::vanilla::UNIVERSAL_ANGER),
            mob_drops: rules.bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS),
            pvp: rules.bool_at(sunrise_game_data::gamerules::vanilla::PVP),
            max_entity_cramming: rules
                .int_at(sunrise_game_data::gamerules::vanilla::MAX_ENTITY_CRAMMING),
            authoritative,
            mob_hooks: authoritative && hooks.mob_hooks(),
            goal_host: authoritative && hooks.goal_host(),
            asks_animal_tame: hooks.animal_tame(),
            asks_living_destroy_block: hooks.living_destroy_block(),
            asks_baby_spawn: hooks.baby_spawn(),
            host_player: self.player_view(lp),
            host_identity: self.player_identity(lp),
            default_difficulty,
            dragon: self.dragon_target(lp),
            clocks,
        };
        self.server.ordered.world_inputs = Some(inputs);
        self.server.ordered.world_inputs_dirty = false;
    }
    /// Mob `key`'s own turn after `baseTick`.
    pub fn tick_mob_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Result<()> {
        let live = lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|b| !b.is_removed());
        if !live {
            return Ok(());
        }
        self.restore_mob_leash(lp, key);
        self.mob_turn(lp, key)
    }
    /// Advance every mob one tick, then apply their events.
    pub fn tick_creatures(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        // Hurts dealt since the last creature tick (explosions, commands, the
        // systems after it) teleport an enderman before it ticks, not in its AI step.
        self.settle_hurt_teleports(lp)?;
        lp.pl.attack_ticks = lp.pl.attack_ticks.wrapping_add(1);
        self.refresh_gear_knockback_resistance(lp);
        self.tick_lead_sweeps(lp);
        let ticked = sunrise_level::spans::time("tick_creature_entities", || {
            crate::rng_count::in_consumer(crate::rng_count::Consumer::MobBatch, || {
                self.tick_creature_entities(lp)
            })
        });
        self.dismount_underwater_mob_riders(lp);
        ticked
    }

    /// `EntityTickList.forEach` over the projectiles listed at the pass's start, then the queued blasts and bursts.
    pub fn tick_projectiles_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            if !lp
                .common
                .lv
                .store
                .base(key)
                .is_some_and(|b| !b.is_removed())
            {
                continue;
            }
            self.tick_projectile_body(lp, key)?;
        }
        self.flush_lan_explosions(lp);
        self.flush_wind_bursts(lp)
    }
    /// `EvokerFangs.tick` over the fangs listed at the pass's start.
    pub fn tick_fangs_now(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .fangs
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            self.tick_fangs_body(lp, key)?;
        }
        Ok(())
    }
    /// `stack.getItem() instanceof SpawnEggItem`: only eggs carry a default `minecraft:entity_data`.
    pub(in crate::game) fn is_spawn_egg(&self, stack: &ItemStack) -> bool {
        self.common
            .res
            .items()
            .component_defaults
            .get(stack.item.as_ref())
            .is_some_and(|defaults| defaults.get_str("minecraft:entity_data").is_some())
    }
    /// `SpawnEggItem.useOn` for a block, or `use` for a fluid source.
    pub(in crate::game::server_side) fn use_spawn_egg(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> Result<bool> {
        let fluid = matches!(self.server.guest_use, Some(super::GuestUse::Item(_)));
        let Some(hit) = (if fluid {
            self.spawn_egg_fluid_hit(lp)
        } else {
            self.pick(lp)
        }) else {
            return Ok(false);
        };
        // ItemStack.useOn in adventure mode: an egg used on a block without a
        // matching `can_place_on` passes to `use`, whose fluid ray finds none.
        if !fluid && !self.may_use_on(lp, hit.pos) {
            return Ok(false);
        }
        let items = self.common.res.shared_items();
        let Some(data) = sunrise_sim::block_entity_item::item_entity_data(stack, &items)
            .filter(|data| self.common.spawn_egg_allowed(&data.kind))
        else {
            self.server.use_failed = true;
            return Ok(true);
        };
        if fluid
            && !self.may_build(lp)
            && !self.can_place_on_in_adventure(
                lp,
                [
                    hit.pos[0] - hit.face[0],
                    hit.pos[1] - hit.face[1],
                    hit.pos[2] - hit.face[2],
                ],
            )
        {
            self.server.use_failed = true;
            return Ok(true);
        }
        // SpawnEggItem.useOn on a spawner sets its mob (and an op's egg data).
        let spawner_data = self.acting_player_is_op(lp).then_some(data.compound);
        if let Some(done) = self.use_spawn_egg_on_spawner(lp, hit.pos, &data.kind, spawner_data) {
            if done {
                self.swing_arm(lp);
                self.award_stat(lp, "used", &stack.item, 1);
                self.consume_held(lp);
            }
            return Ok(true);
        }
        // useOn: a clicked block without a collision shape (vines, grass)
        // takes the mob itself, any other the one on the clicked face.
        let p = if fluid || self.collision_empty(lp, hit.pos) {
            hit.pos
        } else {
            [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ]
        };
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]),
            f64::from(p[2]) + 0.5,
        ];
        let Some(joined) = self.spawn_mob_spawned_joined(
            lp,
            &data.kind,
            at,
            SpawnSite::Finalizing(SpawnReason::SpawnItemUse),
        ) else {
            return Ok(false);
        };
        let id = joined.id;
        // SpawnEggItem.spawnMob: `EntityType.create` finalizes the mob, then
        // `PostSpawnProcessor` puts the egg's components on it.
        let variants = self.server.world_tables.0.as_ref().map_or_else(
            || self.common.res.variants(),
            |tables| tables.variants.as_ref(),
        );
        if let Some(key) = self.mob_key_by_id(lp, id)
            && let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
            && let Some(mut base) = lp.common.lv.store.base(key).copied()
        {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                sunrise_sim::entity_nbt::apply_item_components(m, &mut base, &mut synced, stack);
                sunrise_sim::entity_nbt::apply_item_variant_components(
                    m,
                    &mut synced,
                    stack,
                    variants,
                );
            }
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        }
        self.apply_spawn_egg_entity_data(lp, id, &data);
        self.lan_add_joined_batch(lp, &joined.keys);
        self.post_block_game_event(lp, "minecraft:entity_place", p, Some(Who::Player), None);
        self.award_stat(lp, "used", &stack.item, 1);
        self.swing_arm(lp);
        self.consume_held(lp);
        Ok(true)
    }
    pub(in crate::game) fn finish_creature_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        laps: &mut sunrise_level::spans::Laps,
        primable: &[(u32, i32)],
    ) -> Result<()> {
        self.drain_entity_inside(lp);
        laps.lap("creature_events");
        self.tick_projectiles(lp)?;
        self.drain_entity_inside(lp);
        self.tick_fangs_now(lp)?;
        laps.lap("creature_projectiles");
        self.tick_allays(lp);
        self.tick_pandas(lp);
        self.tick_foxes(lp);
        self.tick_dolphins(lp);
        self.tick_mob_looting(lp);
        self.tick_sniffer_server(lp);
        self.piglin_pickups(lp);
        self.sulfur_cube_pickups(lp);
        self.sulfur_cube_power_priming(lp, primable);
        laps.lap("creature_systems");
        // Hurt and death sounds of damage dealt outside the mob ticks.
        let mut queued = Vec::new();
        for (_, m) in lp.common.lv.bodies.mobs.iter_mut() {
            queued.append(&mut m.outbox);
        }
        self.handle_mob_events(lp, queued)?;
        // The enderman teleports those hurts asked for (`Enderman.hurtServer`).
        self.settle_hurt_teleports(lp)?;
        laps.lap("creature_outbox");
        // And for the sizes the ticks changed (a pose, a baby grown, a scale).
        self.native_mob_sizes(lp);
        self.native_entity_sizes(lp);
        Ok(())
    }

    /// Server-side arrow events (broadcast sounds, TNT priming, block reactions, game events).
    pub(in crate::game) fn server_arrow_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        event: sunrise_sim::entities::arrows::ArrowEvent,
    ) {
        use sunrise_sim::entities::arrows::{ArrowEvent, BlockReaction};
        match event {
            ArrowEvent::Particle { .. } => {}
            ArrowEvent::PotionPuff { id, .. } => {
                self.lan_entity_event(lp, id as i32, 0, [at.x, at.y, at.z]);
            }
            ArrowEvent::Sound {
                sound,
                volume,
                pitch,
            } => {
                self.server_play_sound_on(
                    6,
                    arrow_sound_name(sound),
                    [at.x, at.y, at.z],
                    volume,
                    pitch,
                );
            }
            ArrowEvent::BubbleColumnParticles { pos } => self.bubble_column_particles(lp, pos),
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
            } => match reaction {
                BlockReaction::PrimeTnt => {
                    if self.tnt_prime_allowed(lp, pos) {
                        self.spawn_primed_tnt(lp, pos, false, owner, None);
                        self.with_level(lp, |b, level, ticks| {
                            b.remove_block(level, ticks, pos, false)
                        });
                        let _ = self.server_process_level_events(lp);
                    }
                }
                BlockReaction::Light(lit) => {
                    let _ = self.level_set(lp, [pos.x, pos.y, pos.z], lit);
                }
            },
            ArrowEvent::SplashEvent => {
                self.projectile_event(lp, "minecraft:splash", None, [at.x, at.y, at.z]);
            }
            ArrowEvent::ShootEvent | ArrowEvent::Drop => {}
        }
    }

    pub(in crate::game) fn server_shulker_lid_push(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shulker: u32,
        area: Aabb,
        delta: [f64; 3],
    ) {
        let lid = Lid::Shulker(shulker);
        let movement = Vec3::new(delta[0], delta[1], delta[2]);
        self.lid_push(lp, lid, area, movement);
    }

    pub(in crate::game) fn server_handle_mob_events_reusable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        events: &mut Vec<MobEvent>,
    ) -> Result<()> {
        let mut actions = NormalMobActions::new(std::mem::take(events));
        let result = self.handle_mob_events_pending(lp, &mut actions);
        *events = actions.root.events.into();
        result
    }

    /// `Entity.sendBubbleColumnParticles` at the top of the column block `pos`.
    pub(in crate::game) fn bubble_column_particles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) {
        for _ in 0..2 {
            let r = lp.common.lv.world.random.get_mut();
            let splash = [
                f64::from(pos.x) + r.next_double(),
                f64::from(pos.y + 1),
                f64::from(pos.z) + r.next_double(),
            ];
            let bubble = [
                f64::from(pos.x) + r.next_double(),
                f64::from(pos.y + 1),
                f64::from(pos.z) + r.next_double(),
            ];
            self.server_level_particles(
                &sunrise_sim::lan::server_effects::ServerParticle::simple(ParticleType::Splash),
                splash,
                [0.0; 3],
                1.0,
                1,
                lp,
            );
            self.server_level_particles(
                &sunrise_sim::lan::server_effects::ServerParticle::simple(ParticleType::Bubble),
                bubble,
                [0.0, 0.01, 0.0],
                0.2,
                1,
                lp,
            );
        }
    }

    /// `MushroomCow.shear`'s explosion puff over a sheared mooshroom.
    pub(in crate::game) fn mooshroom_shear_puff(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        at: [f64; 3],
        height: f64,
    ) {
        let at = [at[0], at[1] + 0.5 * height, at[2]];
        self.server_level_particles(
            &sunrise_sim::lan::server_effects::ServerParticle::simple(ParticleType::Explosion),
            at,
            [0.0; 3],
            0.0,
            1,
            lp,
        );
    }

    /// `ThrownEnderpearl.onHit` for a living non-player owner.
    pub(in crate::game) fn mob_pearl_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        pearl: &Projectile,
        id: u32,
        hit: Hit,
    ) {
        let Some(owner) = self.entity(lp, id) else {
            return;
        };
        fn teleportable(r: MobRead<'_>) -> bool {
            r.synced.alive() && !r.is_removed() && !sunrise_sim::mobs::villager::sleeping(r.mob)
        }
        let Some(from) = self
            .mob_read_by_id(lp, id)
            .filter(|r| teleportable(*r) && !r.base.is_removed())
            .map(|r| r.base.position())
        else {
            return;
        };
        let dimension = lp.common.lv.dim();
        let failures = mod_api::runtime::isolated_failures();
        let _: std::result::Result<(), ()> = self.storage_transaction(lp, |game, lp, _| {
            let (mut target, _, cancel) =
                game.native_pearl_teleport(lp, owner, shot, from, pearl.previous, 0.0, hit);
            if mod_api::runtime::isolated_failures() != failures {
                return Err(());
            }
            if cancel
                || lp.common.lv.dim() != dimension
                || game.entity(lp, id) != Some(owner)
                || !game
                    .mob_read_by_id(lp, id)
                    .is_some_and(|r| teleportable(r) && r.base.position() == from)
            {
                return Ok(());
            }
            if !target.iter().all(|v| v.is_finite()) {
                target = [pearl.previous.x, pearl.previous.y, pearl.previous.z];
            }
            if !crate::game::native_entity_moves::in_bounds(target) {
                return Ok(());
            }
            let _ = game.place_teleport_filed(
                lp,
                crate::game::commands::Target::Mob(id),
                target,
                None,
                [false; 3],
                true,
            );
            if let Some(key) = game.mob_key_by_id(lp, id) {
                if let Some((mut actor, _)) = game.edit_server(lp).turn_view(key) {
                    actor.set_fall_distance(0.0);
                }
                let lv = &mut lp.common.lv;
                if let (Some(m), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key)) {
                    let mut old = m.server_old();
                    old.yaw = base.yaw;
                    old.pitch = base.pitch;
                    m.set_server_old(old);
                }
            }
            game.server_play_sound("minecraft:entity.player.teleport", target, 1.0, 1.0);
            Ok(())
        });
    }

    /// Create a mob of `kind` at a position, finalized like a natural spawn.
    pub fn spawn_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(lp, kind, at, persistent, site, None)?;
        let joined = self.insert_spawned_mob(lp, mob)?;
        self.lan_add_joined_batch(lp, &joined.keys);
        Some(joined.id)
    }
    /// Create a mob of `kind` at a position without `finalizeSpawn`'s rolls,
    /// matching vanilla `EntityType.create(level, reason)`; the caller adds it at its `addFreshEntity`.
    pub fn spawn_mob_raw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(lp, kind, at, persistent, SpawnSite::Raw, None)?;
        self.insert_spawned_mob(lp, mob).map(|joined| joined.id)
    }
    /// `SummonCommand` and `SpawnEggItem`: vanilla spawns the mob, but it
    /// never calls `Mob.setPersistenceRequired` for it, so the mob is not
    /// persistent: the despawn rule holds it like any other mob, and only
    /// its NBT can make it persistent.
    pub fn spawn_mob_spawned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        site: SpawnSite,
    ) -> Option<u32> {
        self.spawn_mob_spawned_joined(lp, kind, at, site)
            .map(|joined| joined.id)
    }
    /// [`spawn_mob_spawned`](Self::spawn_mob_spawned) for a flow that configures the mob before vanilla's `addFreshEntity`: the caller adds `keys` after its setup.
    pub(in crate::game) fn spawn_mob_spawned_joined(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        site: SpawnSite,
    ) -> Option<JoinedMob> {
        // Dragons have a separate entity implementation, but eggs use the same spawn path.
        if matches!(kind, "ender_dragon" | "minecraft:ender_dragon") {
            let id = self.spawn_dragon_spawned(lp, at, site)?;
            return Some(Self::joined_dragon(id));
        }
        // The spawn is not a natural one (no jockeys, the patrol leader roll
        // stays), but the mob is not persistent: vanilla's SummonCommand
        // never calls setPersistenceRequired. The flag is false from the
        // start, before the mob joins the level, so a mod's own write in the
        // entity_join hook survives it - clearing it after the join would
        // wipe what the hook set (Mob.setPersistenceRequired from
        // entity_join_level).
        let mob = self.create_mob_reason(lp, kind, at, false, site, None)?;
        self.insert_spawned_mob(lp, mob)
    }
    /// [`spawn_mob_spawned`](Self::spawn_mob_spawned) for a mob that starts
    /// moving or turned: `velocity` (`Entity.setDeltaMovement`) and, when
    /// given, `[yaw, pitch]` in place of the level random's yaw, set before
    /// it joins. The kind resolves as `spawn_mob_spawned`'s (`cow` is
    /// `minecraft:cow`), and the ender dragon takes its own creation, facing
    /// the given yaw; it has no momentum or pitch of its own here, so a
    /// dragon given a velocity or a pitch is refused.
    pub(in crate::game) fn spawn_mob_spawned_moving_joined(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        site: SpawnSite,
        velocity: Vec3,
        rotation: Option<[f32; 2]>,
    ) -> Option<JoinedMob> {
        if matches!(kind, "ender_dragon" | "minecraft:ender_dragon") {
            if velocity != Vec3::ZERO || rotation.is_some_and(|[_, pitch]| pitch != 0.0) {
                return None;
            }
            let id = self.spawn_dragon_facing(lp, at, site, rotation.map(|[yaw, _]| yaw))?;
            return Some(Self::joined_dragon(id));
        }
        // Not persistent, as `spawn_mob_spawned`'s mob.
        let mut mob = self.create_mob_reason(lp, kind, at, false, site, rotation.map(|r| r[0]))?;
        mob.base.velocity = velocity;
        if let Some([_, pitch]) = rotation {
            let mut old = mob.mob.server_old();
            old.pitch = pitch;
            mob.mob.set_server_old(old);
            mob.base.pitch = pitch;
        }
        self.insert_spawned_mob(lp, mob)
    }

    /// A mob the server built into the store with the riders finalizeSpawn made, each join told in `addFreshEntityWithPassengers` order; the caller adds the returned tree (`lan_add_joined_batch`) at its `addFreshEntity`. None once a listener removed the mob, its kept riders then added at once.
    pub(in crate::game) fn insert_spawned_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        new_mob: NewMob,
    ) -> Option<JoinedMob> {
        let id = new_mob.base.id.get();
        let NewMob {
            base,
            cold,
            mob,
            synced,
            rides,
            created,
        } = new_mob;
        let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
        self.seat_pending_rides(lp, &rides);
        let kept = self.announce_fresh_join(lp, key, id) && self.join_held(lp, key, id);
        let mut keys = Vec::with_capacity(created.len() + 1);
        if kept {
            keys.push(key);
        }
        for rider in created {
            let Some(rider_id) = lp.common.lv.store.base(rider).map(|b| b.id.get()) else {
                continue;
            };
            if !kept {
                self.add_fresh(lp, rider, rider_id);
            } else if self.announce_fresh_join(lp, rider, rider_id)
                && self.join_held(lp, rider, rider_id)
            {
                keys.push(rider);
            }
        }
        kept.then_some(JoinedMob { id, keys })
    }
    /// The [`JoinedMob`] of a dragon `spawn_dragon_facing` placed: that spawn adds it itself, so nothing is left to add.
    fn joined_dragon(id: u32) -> JoinedMob {
        JoinedMob {
            id,
            keys: Vec::new(),
        }
    }
    /// `Mob.burnUndead` for a mob in daylight with an item on its sun
    /// protection slot (the head, or the body for a zombie horse or
    /// nautilus): `hurtAndBreak(random.nextInt(2))` on a damageable item, and
    /// when it breaks the slot empties and `onEquippedItemBroken` broadcasts
    /// the break event.
    pub fn wear_sun_protection(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        use sunrise_core::equipment_slot::EquipmentSlot;
        let Some((key, m, base)) = self.mob_and_base(lp, id) else {
            return;
        };
        let slot = m.sun_protection_slot();
        let body = slot == EquipmentSlot::Body;
        let Some(stack) = m.item_by_slot(slot) else {
            return;
        };
        if !sunrise_sim::stations::is_damageable(self.common.res.items(), &stack) {
            return;
        }
        let at = base.position().components();
        let Some(amount) = lp
            .common
            .lv
            .bodies
            .mobs
            .get_mut(key)
            .map(|m| m.random.next_int_bound(2).unwrap_or(0) as u32)
        else {
            return;
        };
        if amount == 0 {
            return;
        }
        let (updated, broken) = self.damage_living_stack(lp, &stack, amount, id);
        let Some(m) = self.mob_object_mut(lp, id) else {
            return;
        };
        if m.item_by_slot(slot).as_ref() != Some(&stack) {
            return;
        }
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            // LivingEntity.entityEventForEquipmentBreak: head 49, body 65.
            self.lan_entity_event(lp, id as i32, if body { 65 } else { 49 }, at);
        }
    }
    /// `LivingEntity.updateFallFlying`'s wear, `ItemStack.hurtAndBreak(1, this,
    /// slot)` on the glider `MobEvent::GliderWear` picked: Unbreaking (from the
    /// level's random, `Enchantment.modifyItemFilteredCount`) may save it, and
    /// the rest goes on the stack where it is worn. Only a part's `break_now`
    /// breaks one (`canGlideUsing` picks none a point would break): emptied, with its event.
    pub fn wear_mob_glider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        slot: sunrise_core::equipment_slot::EquipmentSlot,
    ) {
        let Some(stack) = self
            .mob_object(lp, id)
            .and_then(|m| sunrise_sim::mobs::finalize::equipment_stack(m, slot))
        else {
            return;
        };
        if !sunrise_sim::stations::is_damageable(self.common.res.items(), &stack) {
            return;
        }
        let (updated, broken) = self.damage_living_stack(lp, &stack, 1, id);
        let Some(at) = self
            .mob_and_base(lp, id)
            .map(|(_, _, b)| b.position().components())
        else {
            return;
        };
        let Some(m) = self.mob_object_mut(lp, id) else {
            return;
        };
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            let event = sunrise_sim::mobs::item_break::equipment_break_event(slot);
            self.lan_entity_event(lp, id as i32, event, at);
        }
    }
    /// `LivingEntity.hurtArmor` -> `LivingEntity.doHurtEquipment`, from the hit
    /// `MobEvent::ArmorHurt` reported. Only `Horse` overrides `hurtArmor` for a
    /// mob, and its override asks for the BODY slot alone.
    pub fn hurt_mob_armor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        damage: f32,
        source: &HurtSource<'_>,
    ) {
        self.hurt_mob_equipment(lp, id, damage, source, &[EquipmentSlot::Body]);
    }
    /// `LivingEntity.doHurtEquipment` of a mob's `slots`: each piece that wears loses
    /// `max(1, damage / 4)` durability, Unbreaking applied, after one `armor_hurt` for all.
    pub(in crate::game::server_side) fn hurt_mob_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        damage: f32,
        source: &HurtSource<'_>,
        slots: &[EquipmentSlot],
    ) {
        let Some(amount) = crate::game::server_side::item_durability::wear_points(damage) else {
            return;
        };
        let Some((key, at)) = self
            .mob_and_base(lp, id)
            .map(|(key, _, base)| (key, base.position().components()))
        else {
            return;
        };
        let wearer = Wearer { id, key, at };
        let Some(equipment) = self.live_mob_of(lp, wearer).map(Mob::equipment_stacks) else {
            return;
        };
        let wears = |me: &Self, slot: EquipmentSlot| {
            equipment[slot as usize]
                .as_ref()
                .filter(|stack| me.wears_when_hurt(stack, source.damage_type))
        };
        if !mod_api::__private::listened(mod_api::HookId::ArmorHurt) {
            let mut seen = 0u8;
            for &slot in slots {
                let bit = 1u8 << slot as u8;
                if seen & bit != 0 {
                    continue;
                }
                seen |= bit;
                if let Some(before) = wears(self, slot).cloned() {
                    self.wear_mob_slot(lp, wearer, slot, before, amount);
                }
            }
            return;
        }
        let mut eligible: Vec<(EquipmentSlot, ItemStack, u32)> = Vec::new();
        for &slot in slots {
            if eligible.iter().any(|(listed, ..)| *listed == slot) {
                continue;
            }
            if let Some(stack) = wears(self, slot) {
                eligible.push((slot, stack.clone(), amount));
            }
        }
        if eligible.is_empty() {
            return;
        }
        let kind = self
            .live_mob_of(lp, wearer)
            .map(sunrise_gameplay_common::game::native_hooks::mob_kind)
            .unwrap_or_default();
        let worked_out = sunrise_gameplay_common::game::durability_damage(damage);
        // A piece a mod cannot be shown is not worn: it could not veto or change it.
        let mut entries: Vec<mod_api::ArmorHurt> = Vec::with_capacity(eligible.len());
        eligible.retain(|(slot, stack, _)| match stack.try_into_api() {
            Ok(stack) => {
                entries.push(mod_api::ArmorHurt {
                    slot: *slot,
                    stack,
                    damage: worked_out,
                    new_damage: worked_out,
                });
                true
            }
            Err(error) => {
                log::warn!(
                    "armor_hurt: not wearing {} in {slot:?}: {error:?}",
                    stack.item
                );
                false
            }
        });
        let mut cancel = false;
        self.native_armor_hurt(lp, None, id, &kind, source, &mut entries, &mut cancel);
        if cancel {
            return;
        }
        for (slot, before, amount) in eligible {
            let amount = sunrise_gameplay_common::game::answered_wear(&entries, slot, amount);
            self.wear_mob_slot(lp, wearer, slot, before, amount);
        }
    }
    /// The mob `wearer` names while it is still that live mob: a mod may remove it or free its id.
    fn live_mob_of<'l>(
        &self,
        lp: &'l crate::game::server_side::ServerTurn,
        wearer: Wearer,
    ) -> Option<&'l Mob> {
        let (key, mob, base) = self.mob_and_base(lp, wearer.id)?;
        (key == wearer.key && !base.is_removed()).then_some(mob)
    }
    /// Wears `amount` off `before` in `slot` unless a mod swapped, removed or replaced it since.
    fn wear_mob_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wearer: Wearer,
        slot: EquipmentSlot,
        before: ItemStack,
        amount: u32,
    ) {
        let worn = |me: &Self, lp: &crate::game::server_side::ServerTurn| {
            me.live_mob_of(lp, wearer)
                .is_some_and(|m| m.item_by_slot(slot).as_ref() == Some(&before))
        };
        if amount == 0 || !worn(self, lp) {
            return;
        }
        let amount = crate::game::server_side::item_durability::wear_headroom(&before, amount);
        let (updated, broken) = self.damage_living_stack(lp, &before, amount, wearer.id);
        if !worn(self, lp) {
            return;
        }
        let Some(m) = self.mob_object_mut(lp, wearer.id) else {
            return;
        };
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            // The write above is unjournaled, so its break event is too.
            let event = sunrise_sim::mobs::item_break::equipment_break_event(slot);
            self.broadcast_event_by_id_immediate(lp, wearer.id as i32, wearer.at, event as u8);
        }
    }
    /// `Mob.convertTo(type, ConversionParams.single(...))`: a new mob of
    /// `kind`, made without spawn finalization unless its conversion asks, takes
    /// its place with what `conversion::single` carries over, and the old
    /// mob's riders move onto it. A zombie that comes out of it rolls
    /// `Zombie.handleAttributes(special, CONVERSION)` (the
    /// `postConversionStep` of its `ConversionTracker`). `pre_checked` skips
    /// `LivingConversionEvent.Pre`, which the lightning asks before it picks
    /// its outcome.
    #[allow(clippy::too_many_arguments)]
    pub fn convert_to(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from_key: EntityKey,
        from: &Mob,
        kind: &str,
        params: sunrise_sim::mobs::conversion::Params,
        pre_checked: bool,
        after: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, &mut Mob),
    ) -> Option<u32> {
        self.convert_to_moved(lp, from_key, from, kind, params, pre_checked, None, after)
    }

    /// The `summon` command: spawn a mob in front of the player or at a position.
    pub(in crate::game) fn summon_command_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: Option<[f64; 3]>,
        baby: bool,
    ) -> Result<u32> {
        let at = match at {
            Some(a) => a,
            None => self.common.default_summon_position(&lp.common)?,
        };
        let joined = self
            .spawn_mob_spawned_joined(lp, kind, at, SpawnSite::Finalizing(SpawnReason::Command))
            .ok_or_else(|| format!("unknown or unsupported mob {kind}"))?;
        let id = joined.id;
        if baby && let Some(m) = self.mob_object_mut(lp, id) {
            m.extra.age = if m.species() == Species::Sniffer {
                sunrise_sim::mobs::sniffer::BABY_START_AGE
            } else {
                -24000
            };
        }
        self.lan_add_joined_batch(lp, &joined.keys);
        Ok(id)
    }

    /// What the generator finalizes this level's structure mobs with.
    pub(in crate::game) fn share_spawn_conditions(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if let Some(terrain) = lp.common.lv.end.locator() {
            let day_time = self.common.day_time(&lp.common.lv);
            terrain.set_spawn_conditions(self.difficulty_id(lp) as u8, day_time);
        }
    }
    /// Fires `FinalizeSpawnEvent`, lets listeners skip class initialization, and returns whether the mob may be admitted.
    pub fn finalize_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: &mut NewMob,
        reason: SpawnReason,
        spawner: Option<mod_api::Spawner>,
    ) -> bool {
        self.flush_unjoined_mob_parts(lp, mob.base.id.get(), &mut mob.mob);
        let mut group = None;
        let (outcome, difficulty) = self.finalize_spawn_event(
            lp,
            &mut mob.base,
            &mut mob.cold,
            &mut mob.mob,
            &mut mob.synced,
            reason,
            spawner,
            &mut group,
        );
        if !outcome.skip_initialization {
            self.finalize_grouped(lp, mob, &difficulty, reason, group);
        }
        !outcome.veto_admission
    }
    /// `Mob.finalizeSpawn`'s event, the half listeners own: they hear the
    /// spawn, cancel it, take it over, set its difficulty, edit the mob
    /// through its lend and change the pack's `group`, which finalization then
    /// reads. The decision and the difficulty the spawn finalizes with come
    /// back together.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn finalize_spawn_event(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        base: &mut EntityBase,
        cold: &mut sunrise_sim::store::cold::ColdBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        reason: SpawnReason,
        spawner: Option<mod_api::Spawner>,
        group: &mut Option<Group>,
    ) -> (
        sunrise_sim::mobs::finalize::SpawnEvent,
        spawning::LocalDifficulty,
    ) {
        let difficulty = self
            .common
            .local_difficulty(&lp.common, base.position().components());
        self.finalize_spawn_with_difficulty(
            lp, base, cold, mob, synced, reason, spawner, difficulty, group,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn finalize_spawn_with_difficulty(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        base: &mut EntityBase,
        _cold: &mut sunrise_sim::store::cold::ColdBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        reason: SpawnReason,
        spawner: Option<mod_api::Spawner>,
        difficulty: spawning::LocalDifficulty,
        group: &mut Option<Group>,
    ) -> (
        sunrise_sim::mobs::finalize::SpawnEvent,
        spawning::LocalDifficulty,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Default::default(), difficulty);
        }
        let at = base.position().components();
        let kind = mob.kind.id.clone();
        self.finalize_spawn_lent(
            lp,
            &kind,
            at,
            reason,
            spawner,
            difficulty,
            Some((mob, base, synced)),
            group,
        )
    }

    /// Query the composed cluster size after the mob joins.
    pub(in crate::game) fn spawn_cluster_size(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: mod_api::MobRef,
        kind: &str,
        vanilla: i32,
    ) -> i32 {
        if !mod_api::__private::has_scoped_hook(mod_api::HookId::SpawnClusterSize)
            || !mod_api::__private::entity_part_hooked(
                mod_api::HookId::SpawnClusterSize,
                "spawn_cluster_size",
                kind,
            )
        {
            return vanilla;
        }
        let mut size = vanilla;
        self.native_spawn_cluster_size(
            lp,
            mod_api::__private::SpawnClusterSizeCall {
                mob,
                vanilla,
                size: &mut size,
            },
            kind,
        );
        size
    }
    /// The shared finalization decision for a mob type the game keeps apart
    /// from mobs (the dragon), before the entity joins the level: its lend has
    /// a kind and a position and no mob.
    pub(in crate::game) fn finalize_spawn_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::Spawner>,
    ) -> (
        sunrise_sim::mobs::finalize::SpawnEvent,
        spawning::LocalDifficulty,
    ) {
        let difficulty = self.common.local_difficulty(&lp.common, at);
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Default::default(), difficulty);
        }
        self.finalize_spawn_lent(lp, kind, at, reason, spawner, difficulty, None, &mut None)
    }
    /// Fires `finalize_spawn` with `mob` lent to it and the group data as the
    /// API's; a group the listener changed comes back as the game's.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn finalize_spawn_lent(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::Spawner>,
        difficulty: spawning::LocalDifficulty,
        mob: Option<(&mut Mob, &mut EntityBase, &mut MobSyncedWork)>,
        group: &mut Option<Group>,
    ) -> (
        sunrise_sim::mobs::finalize::SpawnEvent,
        spawning::LocalDifficulty,
    ) {
        let mut heard = mod_api::Difficulty::from(difficulty);
        let (mut spawn_cancelled, mut skip_finalize) = (false, false);
        let given = group.as_ref().and_then(|g| {
            crate::game::native_unspawned_mob::native_spawn_group(
                g,
                self.lend_epoch(),
                self.world_variants(),
            )
        });
        let mut native_group = given.clone();
        let mut borrowed = self.borrowed_unspawned_mob_mut(kind, at, mob);
        self.native_finalize_spawn(
            lp,
            mod_api::__private::FinalizeSpawnCall {
                dimension: lp.common.lv.dim().id(),
                kind,
                reason,
                pos: at,
                spawner,
                difficulty: &mut heard,
                spawn_cancelled: &mut spawn_cancelled,
                mob: mod_api::UnspawnedMobEditor::new(&mut borrowed),
                group: &mut native_group,
                cancel: &mut skip_finalize,
            },
        );
        if native_group != given {
            *group = native_group.as_ref().and_then(|g| {
                crate::game::native_unspawned_mob::spawn_group(g, self.world_variants())
            });
        }
        (
            sunrise_sim::mobs::finalize::SpawnEvent {
                skip_initialization: skip_finalize,
                veto_admission: spawn_cancelled,
            },
            if skip_finalize {
                difficulty
            } else {
                heard.into()
            },
        )
    }
    /// Generation's animals for the chunks generated since, once lit: chunk
    /// generation places them whether the level ticks or not.
    pub(in crate::game) fn spawn_fresh_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !lp.common.lv.world.chunks.has_fresh() {
            return;
        }
        let fresh: Vec<(i32, i32)> = lp
            .common
            .lv
            .world
            .chunks
            .fresh_keys_ordered()
            .into_iter()
            .filter(|k| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .get(k)
                    .is_some_and(|c| c.fresh && c.lit)
            })
            .collect();
        for key in fresh {
            if let Some(c) = lp.common.lv.world.chunks.get_mut(&key) {
                Arc::make_mut(c).fresh = false;
            }
            lp.common.lv.world.chunks.remove_fresh(&key);
            self.spawn_generation_creatures(lp, key.0, key.1);
        }
    }

    pub(in crate::game) fn deliver_pending_mob_actions(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if lp.lv.mob_outputs.is_delivering() || lp.lv.mob_outputs.is_empty() {
            return Ok(());
        }
        let mut log = lp.lv.mob_outputs.take_for_delivery();
        let prev_deferred = self.common.creatures.deferred_hits;
        let mut active_pushes = sunrise_sim::mobs::PendingPushes::default();
        let mut keys = Vec::new();
        let delivery = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            while log.has_batches() {
                self.common.creatures.deferred_hits = true;
                let normal_result = self.handle_mob_events_loop(lp, PendingNormal::Log(&mut log));
                self.common.creatures.deferred_hits = prev_deferred;
                normal_result?;
                while let Some(action) = log.pop_guest() {
                    self.lan_guest_mob_event(lp, action);
                }
                log.finish_front_span();
            }
            if !log.pushes.is_empty() {
                active_pushes = log.take_pushes();
                keys = std::mem::take(&mut self.server.ordered.mob_keys_scratch);
                keys.clear();
                keys.extend(lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
                for &key in &keys {
                    let Some(before) = lp.common.lv.store.base(key).copied() else {
                        continue;
                    };
                    if before.is_removed() || !lp.common.lv.bodies.mobs.contains(key) {
                        continue;
                    }
                    let mut base = before;
                    if sunrise_sim::mobs::apply_mob_pushes(
                        &mut active_pushes,
                        before.id.get(),
                        key,
                        &mut base,
                        false,
                    ) {
                        let mut edit = self.edit_server(lp);
                        if !borrowed_tick::base_bits_eq(&base, &before) {
                            borrowed_tick::write_turn_base(&mut edit, key, &base);
                        }
                        edit.request_sync(key, SyncBits::NEEDS);
                    }
                }
                active_pushes.clear();
            }
            Ok(())
        }));
        if keys.capacity() > self.server.ordered.mob_keys_scratch.capacity() {
            keys.clear();
            self.server.ordered.mob_keys_scratch = keys;
        }
        if !active_pushes.is_empty() {
            log.restore_pushes(active_pushes);
        }
        self.common.creatures.deferred_hits = prev_deferred;
        lp.lv.mob_outputs.reinstall_after_delivery(log);
        match delivery {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn emit_death_poofs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gone: impl IntoIterator<Item = (u32, Vec3, f64, f64)>,
    ) {
        for (id, at, _, _) in gone {
            self.lan_entity_event(lp, id as i32, 60, at.components());
        }
    }

    /// Run the owning-level steps of a suspended hit, then let its caller see the real result.
    pub(in crate::game) fn complete_mob_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        hurt: bool,
    ) -> Option<(EntityKey, bool)> {
        self.complete_mob_hurt_with_weapon(lp, key, hurt, None)
    }

    /// `AbstractCubeMob.remove`: split only as the dead body is removed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn split_dead_cube(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut dying: Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
    ) {
        if matches!(
            dying.species(),
            Species::Slime | Species::MagmaCube | Species::SulfurCube
        ) && dying.extra.size > 1
        {
            self.split_cube_children(lp, &mut dying, base, synced);
        }
    }
    /// The killer's side of a mob's death: `ServerPlayer.awardKillScore`'s
    /// statistics and scores, and the `player_killed_entity` trigger.
    pub(in crate::game) fn credit_kill(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
    ) {
        // Player.killedEntity: the killed statistic goes to the causing
        // entity, so a kill by a mob (a tame wolf credited to its owner)
        // leaves it out; ServerPlayer.awardKillScore counts the rest.
        if !killed_by_mob(m) {
            self.award_stat(lp, "killed", &m.kind.id, 1);
        }
        self.award_custom_stat(lp, "mob_kills", 1);
        self.score_player_killed(lp, crate::game::commands::Target::Mob(base.id.get()));
        let view = self.mob_entity(lp, m, base, synced);
        let blow = self.last_blow(lp, m);
        self.trigger_killed(lp, &view, blow.as_ref());
    }
    /// The damage source a mob died to (`die`'s), its direct entity included when the mob
    /// recorded one ([`Mob::last_direct`]).
    pub(in crate::game) fn last_blow(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &Mob,
    ) -> Option<sunrise_sim::advancements::DamageView> {
        let (d, _) = m.last_damage?;
        let mut view = self.damage_view(lp, d);
        if let Some(kind) = m.last_direct {
            view.direct = Some(sunrise_sim::advancements::EntityView {
                kind: kind.into(),
                position: d.from.unwrap_or_default(),
                ..Default::default()
            });
            view.is_direct = false;
        }
        Some(view)
    }
    /// A mob's damage source as advancement predicates see it: its type, the
    /// causing entity, and the projectile when one dealt it.
    pub(in crate::game) fn damage_view(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        d: Damage,
    ) -> sunrise_sim::advancements::DamageView {
        let source = match d.attacker {
            // Its callers are KilledTrigger's: the source as their killing_blow sees it.
            Some(Who::Player) => Some(self.player_entity_for_any(
                lp,
                &[
                    "minecraft:player_killed_entity",
                    "minecraft:kill_mob_near_sculk_catalyst",
                ],
            )),
            Some(Who::Mob(id)) => self
                .mob_read_by_id(lp, id)
                .map(|r| self.mob_entity(lp, r.mob, r.base, r.synced)),
            None => None,
        };
        let projectile = match d.kind {
            DamageKind::Arrow => Some("minecraft:arrow"),
            DamageKind::Fireball => Some("minecraft:fireball"),
            DamageKind::WitherSkull => Some("minecraft:wither_skull"),
            DamageKind::Fireworks => Some("minecraft:firework_rocket"),
            _ => None,
        };
        let direct = match projectile {
            Some(kind) => Some(sunrise_sim::advancements::EntityView {
                kind: kind.into(),
                position: d.from.unwrap_or_default(),
                ..Default::default()
            }),
            None => source.clone(),
        };
        sunrise_sim::advancements::DamageView {
            kind: source_damage_type(d).to_owned(),
            // DamageSource.isDirect: the causing entity is the direct one.
            is_direct: projectile.is_none(),
            direct,
            source,
            ..Default::default()
        }
    }
    /// `LivingEntity.dropExperience`: the experience a dying mob or player is worth once
    /// the mods have had their say; 0 when they cancel it.
    pub(in crate::game) fn living_experience_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: u32,
        kind: &str,
        attacker: Option<u128>,
        original: i32,
    ) -> i32 {
        let (mut amount, mut cancel) = (original, false);
        self.native_living_experience_drop(
            lp,
            entity,
            kind,
            attacker,
            original,
            &mut amount,
            &mut cancel,
        );
        if cancel { 0 } else { amount.max(0) }
    }

    /// Adds the items a dying entity dropped to the level, each at its own
    /// position. With mods, they first hear the list (`native_living_drops`):
    /// edited or canceled.
    pub(in crate::game) fn drop_death_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dying: &DyingDrops<'_>,
        stacks: Vec<(ItemStack, [f64; 3], i32)>,
        pickup_delay: i32,
        mut velocity: impl FnMut(
            &mut Self,
            &mut crate::game::server_side::ServerTurn,
        ) -> Option<[f64; 3]>,
    ) {
        let Some(source) = &dying.source else {
            for (stack, position, age) in stacks {
                let mut random =
                    sunrise_gameplay_common::game::spill_common::prepare_item_random(None);
                random.state.age = age;
                let motion = velocity(self, lp).unwrap_or(random.velocity);
                self.add_item_entity_prepared(
                    lp,
                    stack,
                    position,
                    Some(motion),
                    pickup_delay,
                    Some(random),
                );
            }
            return;
        };
        // Vanilla builds each item entity (and draws its motion) when it
        // collects the drop, before the event sees the list.
        let mut drops: Vec<sunrise_gameplay_common::game::spill_common::BlockItemDrop> = stacks
            .into_iter()
            .map(|(stack, position, age)| {
                let random = sunrise_gameplay_common::game::spill_common::prepare_item_random(None);
                sunrise_gameplay_common::game::spill_common::BlockItemDrop {
                    random: Some(random),
                    stack,
                    position,
                    velocity: velocity(self, lp).unwrap_or(random.velocity),
                    pickup_delay,
                    state: sunrise_gameplay_common::game::spill_common::DropState {
                        age,
                        ..Default::default()
                    },
                }
            })
            .filter(|drop| drop.stack.count > 0 && &*drop.stack.item != "minecraft:air")
            .collect();
        let mut cancel = false;
        if mod_api::__private::listened(mod_api::HookId::LivingDrops)
            && let Ok(mut snapshots) = drops.try_into_api()
        {
            self.native_living_drops(
                lp,
                mod_api::__private::LivingDropsCall {
                    entity: dying.entity,
                    kind: dying.kind,
                    player: dying.player,
                    source,
                    recently_hit: dying.recently_hit,
                    drops: &mut snapshots,
                    cancel: &mut cancel,
                },
            );
            if let Ok(mut next) = snapshots.try_into_engine(self.items()) {
                for (drop, original) in next.iter_mut().zip(&drops) {
                    drop.random = original.random;
                }
                drops = next;
            } else {
                cancel = false;
            }
        }
        if cancel {
            return;
        }
        for drop in drops {
            if drop.stack.count > 0 && &*drop.stack.item != "minecraft:air" {
                self.add_item_drop(lp, drop);
            }
        }
    }
    /// Apply reactions that need the game in `hurtServer`, without waiting for
    /// a mob tick: a Creaking's heart response or a Warden's anger and targeting.
    /// Wardens can react even when the base hurt call returned false.
    pub(in crate::game) fn settle_mob_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        use sunrise_sim::mobs::{creaking, warden};

        let Some((key, m, base)) = self.mob_and_base(lp, id) else {
            return;
        };
        let warden_hurt = m
            .extra
            .warden
            .as_ref()
            .is_some_and(|st| st.has_pending_hurt());
        if !creaking::has_pending_hurt(m) && !warden_hurt {
            return;
        }
        if m.species() == Species::Creaking {
            self.finish_creaking_hurt(lp, key);
            return;
        }
        let mut base = *base;
        let mut events = Vec::new();
        let uuid = self.common.level.player_uuid;
        let rides = self.mob_rides(lp);
        let others: Vec<_> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(k, m)| {
                Some(seen(
                    m,
                    lp.common.lv.store.base(k)?,
                    mob_synced_ref(&lp.common.lv.store, k)?,
                    &rides,
                    uuid,
                    self.items(),
                ))
            })
            .collect();
        let Some(mut mob) = lp.common.lv.bodies.mobs.remove(key) else {
            return;
        };
        {
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let world = view.mob_world_base(&others);
            if let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) {
                warden::handle_hurt(&mut mob, &mut base, synced, &world, &mut events);
            }
        }
        lp.common.lv.bodies.mobs.insert(key, mob);
        self.commit_base(lp, key, &base);
        if !events.is_empty() {
            let _ = self.handle_mob_events(lp, events);
        }
    }

    pub(in crate::game) fn settle_creaking_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        if let Some(key) = self.mob_key_by_id(lp, id)
            && lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(sunrise_sim::mobs::creaking::has_pending_hurt)
        {
            self.finish_creaking_hurt(lp, key);
        }
    }

    pub(in crate::game) fn finish_creaking_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return;
        };
        let lv = &mut lp.common.lv;
        let (Some(mob), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key)) else {
            return;
        };
        let mut events = Vec::new();
        let reaction = sunrise_sim::mobs::creaking::take_hurt(mob, base, &mut events);
        let _ = self.handle_mob_events(lp, events);
        let still_here = |lp: &crate::game::server_side::ServerTurn| {
            lp.common.lv.store.is_live(key) && lp.common.lv.bodies.mobs.contains(key)
        };
        if let Some((home, by_player)) = reaction
            && still_here(lp)
        {
            self.creaking_hurt(lp, home, id, by_player);
        }
    }

    /// `TurtleEggBlock.decreaseEggs` after an entity's step or landing won its
    /// roll (`destroyEgg`): the break sound and the remaining eggs (a stack of
    /// one is destroyed after it).
    pub(in crate::game) fn crack_turtle_egg(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Result<()> {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let eggs = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.name == "minecraft:turtle_egg")
            .and_then(|s| s.properties.get("eggs"))
            .and_then(|e| e.parse::<i32>().ok());
        if let Some(eggs) = eggs {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            self.with_level(lp, |b, level, ticks| {
                b.turtle_egg_destroyed_by_player(level, ticks, at, state);
                if eggs <= 1 {
                    b.destroy_block(level, ticks, at, false);
                }
            });
            self.server_process_level_events(lp)?;
        }
        Ok(())
    }
    /// `TurtleEggBlock.randomTick` at the last hatch stage: one baby turtle
    /// per egg, a day from grown, with the egg as its home (the sound, the
    /// crumbs and the block's removal came from the level).
    pub fn hatch_turtles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
    ) {
        let eggs = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("eggs"))
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(1);
        for i in 0..eggs {
            let at = [
                f64::from(pos[0]) + 0.3 + f64::from(i) * 0.2,
                f64::from(pos[1]),
                f64::from(pos[2]) + 0.3,
            ];
            let Some(id) = self.spawn_mob_raw(lp, "minecraft:turtle", at, true) else {
                continue;
            };
            let Some(key) = self.mob_key_by_id(lp, id) else {
                continue;
            };
            let lv = &mut lp.common.lv;
            let (Some(m), Some(mut base)) =
                (lv.bodies.mobs.get_mut(key), lv.store.base(key).copied())
            else {
                continue;
            };
            m.extra.age = -24000;
            m.extra.home = Some(pos);
            m.body_yaw = 0.0;
            m.head_yaw = 0.0;
            base.yaw = 0.0;
            self.commit_base(lp, key, &base);
            self.lan_add_joined(lp, key);
        }
    }

    /// `Animal.finalizeSpawnChildFromBreeding`'s single experience orb, drawn
    /// from the breeding parent after the rule check.
    pub fn award_breeding_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: u32,
        at: [f64; 3],
    ) {
        let mob_drops = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS);
        if let Some(amount) = self
            .mob_object_mut(lp, parent)
            .and_then(|m| sunrise_sim::mobs::breeding_experience(m, mob_drops))
        {
            self.add_orb(lp, at, amount);
        }
    }
    pub(in crate::game) fn breeding_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: u32,
        at: [f64; 3],
        experience: sunrise_sim::mobs::BreedExperience,
    ) {
        match experience {
            sunrise_sim::mobs::BreedExperience::Deferred => {
                self.award_breeding_experience(lp, parent, at)
            }
            sunrise_sim::mobs::BreedExperience::Drawn(Some(amount)) => self.add_orb(lp, at, amount),
            sunrise_sim::mobs::BreedExperience::Drawn(None) => {}
        }
    }
    /// `ServerPlayer.tellNeutralMobsThatIDied`: the mobs within 32 blocks
    /// across and 10 up and down get `NeutralMob.playerDied`, when the
    /// `forgive_dead_players` rule is on. A mob's `Who::Player` is the guest
    /// it is bound to in `bindings` (game/network/lan_mobs.rs), else the host's
    /// player, so only the mobs whose binding is `conn` (`None` for the
    /// host's player) hear it.
    pub(in crate::game) fn tell_neutral_mobs_player_died(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        feet: [f64; 3],
        conn: Option<u32>,
    ) {
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::FORGIVE_DEAD_PLAYERS)
        {
            return;
        }
        let block = feet.map(f64::floor);
        let area = Aabb::new(
            Vec3::new(block[0], block[1], block[2]),
            Vec3::new(block[0] + 1.0, block[1] + 1.0, block[2] + 1.0),
        )
        .inflate(Vec3::new(32.0, 10.0, 32.0));
        if self.server.lan.is_none() {
            return;
        }
        let lv = &lp.common.lv;
        let mobs: Vec<(EntityKey, u32)> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lv.store.base(key)?;
                let id = base.id.get();
                (m.bounds(base).intersects(area)
                    && sunrise_sim::mobs::ai::forgives_dead_player(m)
                    && self.selected_mob_player_conn(lp, key) == conn)
                    .then_some((key, id))
            })
            .collect();
        for (key, id) in mobs {
            let Some(epoch) = self.common.native_lifecycle.epoch() else {
                let lv = &mut lp.common.lv;
                if let (Some(mob), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key)) {
                    sunrise_sim::mobs::ai::forgive_dead_player(mob, base);
                }
                continue;
            };
            let Some(entity_id) = mod_api::EntityId::new(id) else {
                continue;
            };
            let mob_ref = mod_api::MobRef::new(mod_api::EntityRef::new(
                epoch,
                entity_id,
                mod_api::Incarnation::ENTITY,
            ));
            let change = self
                .native_mob_target_event(lp, mob_ref, None, false)
                .and_then(|target| self.native_mob_bind_target(lp, id, target))
                .map_or(
                    sunrise_sim::mobs::TargetChange::Keep,
                    sunrise_sim::mobs::TargetChange::Set,
                );
            let lv = &mut lp.common.lv;
            if let (Some(mob), Some(base), Some(synced)) = (
                lv.bodies.mobs.get_mut(key),
                lv.store.base(key),
                mob_synced_ref(&lv.store, key),
            ) {
                sunrise_sim::mobs::ai::forgive_dead_player_with_change(mob, base, synced, change);
            }
        }
    }

    /// A status effect from a mob, arrow or splash potion (`addEffect`).
    pub fn give_player_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        self.give_mob_effect(lp, effect, ticks, amplifier, false);
    }

    /// [`Self::give_player_effect`] with an explicit causing entity for `MobEffectEvent.Added`.
    pub(in crate::game) fn give_player_effect_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        source: Option<mod_api::EntityRef>,
    ) {
        self.give_mob_effect_from(lp, effect, ticks, amplifier, false, source);
    }
    /// A mob's effect on the player. Creative and spectator players shrug off
    /// the damaging effects here, but the nautilus's ambient Breath is plain
    /// `addEffect` and lands in every game mode.
    pub(in crate::game) fn give_mob_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
    ) {
        self.give_mob_effect_from(lp, effect, ticks, amplifier, ambient, None);
    }

    fn give_mob_effect_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
        source: Option<mod_api::EntityRef>,
    ) {
        let immune = lp.common.pl.creative || self.common.spectator(&lp.common);
        if let Some(instance) = mob_effect_instance(effect, ticks, amplifier, ambient, immune) {
            self.add_player_effect_from(lp, instance, source);
        }
    }
    /// `WitherRoseBlock.entityInside` for the player: on a server level that
    /// isn't peaceful, `getBeeInteractionEffect` (Wither, 40 ticks) unless the
    /// player is invulnerable to wither damage (creative, spectator). A
    /// server's player gets it from the server.
    pub(in crate::game) fn wither_rose_contact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.common.ui.difficulty == 0 {
            return;
        }
        self.give_player_effect(lp, "minecraft:wither", 40, 0);
    }

    /// One turn of the projectile `key`, then its synced slots but the item written from the row it keeps.
    pub fn tick_projectile_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Result<()> {
        let result = self.tick_projectile_turn(lp, key);
        self.sync_projectile_tick_slots(lp, key);
        result
    }

    /// `Projectile.tick` after `baseTick`: one turn of the projectile `key`, its motion committed before its hit lands.
    fn tick_projectile_turn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Result<()> {
        let Some(base) = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())
            .copied()
        else {
            return Ok(());
        };
        let Some(mut random) = lp.common.lv.store.cold(key).and_then(|c| c.random.clone()) else {
            return Ok(());
        };
        let Some(mut p) = lp.common.lv.bodies.projectiles.remove(key) else {
            return Ok(());
        };
        let pid = base.id.get();
        let (mut pos, mut vel) = (base.position(), base.velocity);
        // ThrownEnderpearl.tick: a dead player's pearl is discarded in place of its tick.
        let vanish = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ENDER_PEARLS_VANISH_ON_DEATH);
        if vanish
            && matches!(p.kind, ProjectileKind::EnderPearl)
            && p.owner == Some(Who::Player)
            && match p.guest {
                Some(c) => {
                    let records = crate::game::server_side::players::ServerPlayersRef::new(
                        &self.server.players,
                        &lp.common.pl,
                        &lp.pl,
                    );
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|h| h.hub.guest_read(c, &records))
                        .is_some_and(|g| g.body.death.dead)
                }
                None => self.player_view(lp).is_some_and(|pv| !pv.alive),
            }
        {
            crate::game::record_departure!(
                lp.common.lv.dim(),
                pid,
                p.entity_type(),
                Some("discarded")
            );
            self.remove_projectile_row(lp, key);
            return Ok(());
        }
        crate::game::record_turn!(lp.common.lv.dim(), pid, p.entity_type(), None);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            let tick_count = actor.tick_count_mut();
            *tick_count = tick_count.wrapping_add(1);
        }
        let section_from = pos;
        let before = (self.native_hears_impacts() && !p.stuck).then(|| ProjectileSnapshot {
            key,
            id: pid,
            body: p.clone(),
            position: pos,
            velocity: vel,
            random: random.clone(),
        });
        let mob_shot = !matches!(p.owner, Some(Who::Player));
        let pvp = !mob_shot && crate::game::lan_pvp::meets_players(&p.kind);
        let shooter = p.guest.filter(|_| !mob_shot).and_then(|c| {
            self.server
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(c))
                .map(|g| Who::Mob(g.entity_id as u32))
        });
        if shooter.is_some() {
            p.owner = shooter;
        }
        let query = TargetQuery::for_projectile(pid, &p, mob_shot || pvp);
        let mut scratch = std::mem::take(&mut self.common.creatures.arrow_hit_scratch);
        let (keep, hit, bubble_tops) = {
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let live = view.live_proj_world(query, &[]);
            let (keep, hit) = if p.arrow.is_some() {
                let rain = self.arrow_rain(lp);
                let scene = view.arrow_scene(&rain);
                sunrise_sim::entities::arrows::tick_to_block_contact_live(
                    &mut p,
                    sunrise_sim::entities::arrows::ArrowBody {
                        id: pid,
                        pos: &mut pos,
                        vel: &mut vel,
                        random: &mut random,
                    },
                    &scene,
                    &live,
                    false,
                    &mut scratch,
                )
            } else {
                p.tick_before_hit(&live, &mut pos, &mut vel, &mut random)
            };
            let mut bubbles = Vec::new();
            if keep && hit == Hit::None && matches!(p.kind, ProjectileKind::EnderPearl) {
                let h = 0.125;
                sunrise_sim::motion::bubble_column_push_over(
                    live.w.world,
                    live.w.registry,
                    live.w.facts,
                    live.w.collision,
                    Aabb::new(
                        Vec3::new(pos.x - h, pos.y, pos.z - h),
                        Vec3::new(pos.x + h, pos.y + 2.0 * h, pos.z + h),
                    ),
                    &mut vel,
                    |bpos| bubbles.push(bpos),
                );
            }
            (keep, hit, bubbles)
        };
        self.common.creatures.arrow_hit_scratch = scratch;
        if shooter.is_some() {
            p.owner = Some(Who::Player);
        }
        self.commit_projectile_flight(lp, key, pos, vel, &random, &p);
        let mut swept = false;
        // ShulkerBullet.tick applies block effects before hitTargetOrDeflectSelf.
        if hit != Hit::None && before.is_some() && p.arrow.is_none() {
            self.sweep_projectile_inside(
                lp,
                &mut p,
                ProjectileMotion {
                    id: pid,
                    pos,
                    vel: &mut vel,
                    random: &mut random,
                },
            );
            self.commit_projectile_flight(lp, key, pos, vel, &random, &p);
            swept = true;
            if p.destroyed {
                if let Some(at) = p.take_shoot_event() {
                    self.projectile_shoot_event(lp, p.owner, p.guest, at.components());
                }
                for splash in p.water_splashes.drain(..) {
                    self.server_apply_item_splash(splash);
                }
                crate::game::record_departure!(
                    lp.common.lv.dim(),
                    pid,
                    p.entity_type(),
                    Some("discarded")
                );
                self.remove_projectile_row(lp, key);
                return Ok(());
            }
        }
        if hit != Hit::None
            && let Some(mut before) = before
        {
            let snapshot = ProjectileSnapshot {
                key,
                id: pid,
                body: p.clone(),
                position: pos,
                velocity: vel,
                random: random.clone(),
            };
            let target = self.native_impact_target(lp, hit);
            lp.common.lv.bodies.projectiles.insert(key, p);
            let canceled = self.native_projectile_impact_canceled(lp, &snapshot, hit);
            let unchanged = !self.projectile_removal_pending(lp, pid)
                && self.projectile_row_is(lp, &snapshot)
                && target.is_some()
                && target == self.native_impact_target(lp, hit);
            if !unchanged {
                return Ok(());
            }
            if canceled {
                before.body.has_been_shot = snapshot.body.has_been_shot;
                if let (Some(arrow), Some(shot)) = (&mut before.body.arrow, &snapshot.body.arrow) {
                    arrow.has_been_shot = shot.has_been_shot;
                }
                let (flown, flies, events) = self.native_projectile_through(lp, before);
                let (owner, guest, to) = (flown.body.owner, flown.body.guest, flown.position);
                if lp.common.lv.bodies.projectiles.contains(key) {
                    if flies {
                        self.store_back_projectile(lp, &flown);
                    } else {
                        self.remove_projectile_row(lp, key);
                    }
                }
                if flies {
                    self.entity_section_step(lp, pid, section_from.components(), to.components());
                }
                for (at, event) in events {
                    if event == sunrise_sim::entities::arrows::ArrowEvent::ShootEvent
                        && matches!(hit, Hit::Block { .. })
                    {
                        self.projectile_shoot_event(lp, owner, guest, at.components());
                    } else {
                        self.server_arrow_event(lp, at, event);
                    }
                }
                return Ok(());
            }
            let Some(row) = lp.common.lv.bodies.projectiles.remove(key) else {
                return Ok(());
            };
            p = row;
        }
        if let Some(at) = p.take_shoot_event() {
            self.projectile_shoot_event(lp, p.owner, p.guest, at.components());
        }
        for splash in p.water_splashes.drain(..) {
            self.server_apply_item_splash(splash);
        }
        if let Some((hurt_at, is_lava)) = p.take_bullet_hurt() {
            let at = hurt_at.components();
            let silent = self.entity_silent(lp, pid);
            let ctx = sunrise_level::sculk::Context {
                owner: p.owner,
                owner_uuid: p
                    .owner_ref
                    .map(|o| sunrise_sim::lan::playerdata::uuid_ints(o.uuid())),
                ..self.entity_event_context(lp, pid, None)
            };
            self.shulker_bullet_hurt(lp, at, silent);
            crate::game::record_departure!(
                lp.common.lv.dim(),
                pid,
                p.entity_type(),
                Some("killed")
            );
            self.remove_projectile_row(lp, key);
            self.post_game_event(lp, "minecraft:entity_damage", at, ctx);
            if is_lava && !silent {
                self.lava_hurt_sound(lp, at);
            }
            return Ok(());
        }
        // Clients generate projectile smoke trails from synced entity state.
        for bpos in bubble_tops {
            self.bubble_column_particles(lp, bpos);
        }
        let mut shot_after_hit = false;
        let mut pending_arrow_events = Vec::new();
        if let Some(a) = p.arrow.as_mut() {
            for event in a.events.drain(..) {
                if event != sunrise_sim::entities::arrows::ArrowEvent::ShootEvent {
                    pending_arrow_events.push(event);
                } else if matches!(hit, Hit::Block { .. }) {
                    shot_after_hit = true;
                } else {
                    self.projectile_shoot_event(lp, p.owner, p.guest, pos.components());
                }
            }
        }
        for event in pending_arrow_events {
            self.server_arrow_event(lp, pos, event);
        }
        let wind = matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        );
        if wind
            && keep
            && let Some(ceiling) = self.wind_ceiling_contact(lp, pos)
        {
            crate::game::record_departure!(
                lp.common.lv.dim(),
                pid,
                p.entity_type(),
                Some("discarded")
            );
            self.remove_projectile_row(lp, key);
            return self.apply_projectile_hit(lp, key, &p, ceiling);
        }
        if (keep || hit != Hit::None && p.arrow.is_none()) && !swept {
            self.sweep_projectile_inside(
                lp,
                &mut p,
                ProjectileMotion {
                    id: pid,
                    pos,
                    vel: &mut vel,
                    random: &mut random,
                },
            );
            self.commit_projectile_flight(lp, key, pos, vel, &random, &p);
            if p.destroyed {
                crate::game::record_departure!(
                    lp.common.lv.dim(),
                    pid,
                    p.entity_type(),
                    Some("discarded")
                );
                self.remove_projectile_row(lp, key);
                return Ok(());
            }
        }
        if keep {
            if hit == Hit::None {
                lp.common.lv.bodies.projectiles.insert(key, p);
                self.entity_section_step(lp, pid, section_from.components(), pos.components());
                return Ok(());
            }
            let hit_snapshot = p.clone();
            lp.common.lv.bodies.projectiles.insert(key, p);
            self.entity_section_step(lp, pid, section_from.components(), pos.components());
            let result = self.apply_projectile_hit(lp, key, &hit_snapshot, hit);
            if result.is_ok() && shot_after_hit {
                self.projectile_shoot_event(
                    lp,
                    hit_snapshot.owner,
                    hit_snapshot.guest,
                    pos.components(),
                );
            }
            return result;
        }
        if hit == Hit::None {
            crate::game::record_departure!(
                lp.common.lv.dim(),
                pid,
                p.entity_type(),
                Some("discarded")
            );
            self.remove_projectile_row(lp, key);
            return Ok(());
        }
        let result = self.apply_projectile_hit(lp, key, &p, hit);
        if let Some(live) = lp.common.lv.bodies.projectiles.get_mut(key) {
            if !live.attachment_lifetime.is_bound() {
                std::mem::swap(&mut live.attachment_lifetime, &mut p.attachment_lifetime);
            }
        } else {
            crate::game::record_departure!(
                lp.common.lv.dim(),
                pid,
                p.entity_type(),
                Some("discarded")
            );
            if lp
                .common
                .lv
                .store
                .base(key)
                .is_some_and(|b| !b.is_removed())
            {
                self.remove_projectile_row(lp, key);
            }
        }
        if result.is_ok() && shot_after_hit {
            self.projectile_shoot_event(lp, p.owner, p.guest, pos.components());
        }
        result
    }

    /// Writes a projectile turn's flight back to the store: position, motion and the body's `(yaw, pitch)`.
    fn commit_projectile_motion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        pos: Vec3,
        vel: Vec3,
        (yaw, pitch): (f32, f32),
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_rotation(yaw, pitch);
        }
    }

    /// The acting player's exact body as an entity handle.
    fn acting_player_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<mod_api::EntityRef> {
        let player = self.native_acting_player(lp)?;
        self.server_player_body(lp, player)
            .map(mod_api::PlayerBodyRef::entity)
    }

    /// The motion and random of projectile `key` as a flight runs them on locals.
    fn projectile_flight(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<ProjectileFlight> {
        let lv = &lp.common.lv;
        let base = lv.store.base(key)?;
        Some(ProjectileFlight {
            id: base.id.get(),
            pos: base.position(),
            vel: base.velocity,
            random: lv.store.cold(key)?.random.clone()?,
        })
    }

    /// [`Self::commit_projectile_motion`] with the projectile's own random, after a flight ran on locals.
    fn commit_projectile_flight(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        pos: Vec3,
        vel: Vec3,
        random: &sunrise_core::random::EntityRandom,
        p: &Projectile,
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_rotation(p.yaw, p.pitch);
            actor.set_on_ground(p.ground.on_ground);
            if let Some(arrow) = p.arrow.as_deref() {
                actor.set_fire_ticks(arrow.fire_ticks);
                actor.set_fall_distance(arrow.fall_distance);
                actor
                    .flags_mut()
                    .set(BaseFlags::NO_PHYSICS, arrow.no_physics);
            } else {
                actor.set_fire_ticks(p.fire_ticks);
                actor.set_fall_distance(p.fall_distance);
            }
        }
        drop(edit);
        self.commit_projectile_random(lp, key, random);
    }

    /// Writes `random` back as projectile `key`'s own random.
    fn commit_projectile_random(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        random: &sunrise_core::random::EntityRandom,
    ) {
        if let Some(slot) = lp.common.lv.store.random_mut(key) {
            slot.clone_from(random);
        }
    }

    /// One landed projectile hit (`Projectile.onHit`) of the projectile `key`, whose motion the store holds.
    pub(in crate::game) fn apply_projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
    ) -> Result<()> {
        let Some((pid, movement)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|b| (b.id.get(), b.velocity))
        else {
            return Ok(());
        };
        // Arrows dispatch each entity in `finish_arrow_step` directly so mixed mob/player batches
        // preserve shooter context and exact pierced entity ids.
        if matches!(
            p.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. }
        ) && matches!(hit, Hit::Entity { .. })
        {
            return self.projectile_hit(lp, key, p, hit);
        }
        // A player's snowball/egg/thrown on another player lands as the victim's hurt.
        if let Some(victim) = self.projectile_pvp_victim(p, hit) {
            return self.projectile_hits_player(lp, key, p, hit, victim);
        }
        // A guest's projectile lands as theirs: a pearl takes them, what it
        // hurts answers to them. One hitting the host stays the host's hit.
        match p.guest {
            Some(conn)
                if !matches!(
                    hit,
                    Hit::Entity {
                        who: Who::Player,
                        ..
                    }
                ) =>
            {
                self.guest_projectile_hit(lp, conn, key, p, hit)?;
            }
            _ => self.projectile_hit(lp, key, p, hit)?,
        }
        // LlamaSpit.tick lands the hit before replacing the live velocity with
        // its pre-hit movement, scaled by drag and affected by gravity.
        if p.kind == ProjectileKind::LlamaSpit
            && matches!(hit, Hit::Entity { .. })
            && !self.projectile_removal_pending(lp, pid)
        {
            let lv = &mut lp.common.lv;
            let (Some(spit), Some(base)) = (lv.bodies.projectiles.get_mut(key), lv.store.base(key))
            else {
                return Ok(());
            };
            let (from, mut pos, mut vel) = (base.position(), base.position(), base.velocity);
            spit.finish_spit_motion(&mut pos, &mut vel, movement);
            let rotation = (spit.yaw, spit.pitch);
            self.commit_projectile_motion(lp, key, pos, vel, rotation);
            self.entity_section_step(lp, pid, from.components(), pos.components());
        }
        Ok(())
    }
    /// `LivingEntity.hurtServer` for a snowball, egg or pearl (`kind`) that hurt the mob `id`,
    /// 0 damage included: the accepted hit already credited its owner; for a player,
    /// also fire PLAYER_HURT_ENTITY.
    pub(in crate::game) fn thrown_hurt_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        id: u32,
        kind: &str,
        amount: f32,
    ) {
        if p.owner == Some(Who::Player)
            && let Some(at) = lp.common.lv.store.base(key).map(|b| b.position())
            && let Some(r) = self.mob_read_by_id(lp, id)
        {
            let victim = self.mob_entity(lp, r.mob, r.base, r.synced);
            let direct = sunrise_sim::advancements::EntityView {
                kind: kind.into(),
                position: at.components(),
                ..Default::default()
            };
            self.player_hit(lp, &victim, "minecraft:thrown", Some(direct), amount);
        }
    }
    /// `projectile_hit` for a projectile the guest `conn` shot, run as them;
    /// as the host's when they have left.
    pub(in crate::game) fn guest_projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
    ) -> Result<()> {
        let result = self.as_player(lp, conn, |g, lp| g.projectile_hit(lp, key, p, hit));
        // The mob hit now answers to the guest (LivingEntity.lastHurtByPlayer).
        if result.is_some()
            && self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|guest| guest.participates_online())
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && let Some(key) = self.mob_key_by_id(lp, id)
        {
            self.set_mob_selected_player(lp, key, conn);
        }
        match result {
            Some(r) => r,
            None => self.projectile_hit(lp, key, p, hit),
        }
    }
    /// `EnchantmentHelper.doPostAttackEffects` after the player's shot `p`
    /// (its `direct` entity, a hit of `damage_type`) hurt the mob `who`: the
    /// victim's own post-attack enchantments answer the player (Thorns).
    pub(in crate::game) fn shot_post_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        _shot: u32,
        p: &Projectile,
        who: Who,
        damage_type: &str,
    ) {
        let attack = self.current_attack(lp);
        let (victim, kind) = match who {
            Who::Player => (self.own_entity_id(lp) as u32, "minecraft:player".into()),
            Who::Mob(id) => {
                let Some(target) = self.level_entity(lp, id as i32) else {
                    return;
                };
                (id, self.target_type(lp, target))
            }
        };
        self.shot_post_attack_against(lp, p, victim, &kind, &attack, damage_type);
    }

    fn shot_post_attack_against(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &Projectile,
        victim: u32,
        kind: &str,
        attack: &Attack,
        damage_type: &str,
    ) {
        let source = attack.player_source(damage_type, attack.attacker);
        let weapon = p
            .arrow
            .as_ref()
            .and_then(|arrow| arrow.fired_from_weapon.as_ref());
        if p.arrow.is_some() {
            self.post_attack(lp, victim, kind, attack, source, weapon, false);
        } else {
            self.post_attack_from_hand(lp, victim, kind, attack, source);
        }
    }
    /// `BellBlock.onProjectileHit`: a projectile that strikes the bell proper
    /// rings it, and a player's shot counts as the player's ring.
    pub(in crate::game) fn bell_projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &ProjectileHitter,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let Some(face) = Direction::ALL.into_iter().find(|d| d.normal() == face) else {
            return;
        };
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        let rang = self.with_level(lp, |b, level, ticks| {
            b.bell_projectile_hit(level, ticks, block, face, at.y)
        });
        if rang {
            let _ = self.server_process_level_events(lp);
            if p.owner == Some(Who::Player) {
                self.award_custom_stat(lp, "bell_ring", 1);
            }
        }
    }
    /// `AmethystBlock.onProjectileHit`: a projectile that strikes an amethyst
    /// block rings `block.amethyst_block.chime` there, pitched by the level random.
    pub(in crate::game) fn amethyst_projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if &*self.common.res.facts().get(state).name != "minecraft:amethyst_block" {
            return;
        }
        let pitch = 0.5 + lp.common.lv.world.random.get_mut().next_float() * 1.2;
        lp.common
            .lv
            .level_events
            .push(sunrise_world::level::LevelEvent::Sound {
                pos: BlockPos::new(pos[0], pos[1], pos[2]),
                sound: "minecraft:block.amethyst_block.chime".into(),
                source: None,
                volume: 1.0,
                pitch,
            });
        let _ = self.server_process_level_events(lp);
    }
    /// `onProjectileHit` of chorus flowers, decorated pots and speleothems
    /// (pointed dripstone, sulfur spikes): an impact projectile
    /// (`#impact_projectiles`) breaks the block when `Projectile.mayInteract`
    /// and `Projectile.mayBreak` allow it, which takes the
    /// `projectiles_can_break_blocks` rule and a shooter that may break blocks
    /// (`canBreakBlockInAdventureMode`: a resolved mob's arrow needs its
    /// actual projectile predicate and mob_griefing). Other owner/kind paths
    /// retain their existing policy. A pot is cracked first (flags 260).
    pub fn projectile_breaks_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        p: &Projectile,
        pos: [i32; 3],
    ) {
        use sunrise_command::args::GameMode;
        let impact = matches!(
            p.kind,
            ProjectileKind::Arrow { .. }
                | ProjectileKind::SpectralArrow { .. }
                | ProjectileKind::Snowball
                | ProjectileKind::Thrown(_)
                | ProjectileKind::Egg
                | ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        );

        let shooter_may_break = match p.owner {
            Some(Who::Player) => lp.common.pl.mode != GameMode::Adventure,
            Some(Who::Mob(_)) => {
                matches!(
                    p.kind,
                    ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. }
                ) && self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
                    && p.arrow
                        .as_ref()
                        .and_then(|a| a.can_break.as_ref())
                        .is_some_and(|predicate| {
                            crate::game::game_mode::projectile_predicate_supported(predicate)
                                && self.adventure_predicate_at(lp, predicate, pos)
                        })
            }
            None => {
                let at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
                !p.owner_ref.is_some_and(|owner| {
                    sunrise_sim::entities::arrows::OwnerLookup::non_player_entity(
                        &at,
                        sunrise_sim::lan::playerdata::uuid_ints(owner.uuid()),
                    )
                })
            }
        };
        if !impact
            || !shooter_may_break
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
        {
            return;
        }
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        // `destroyBlock(pos, true, projectile)`; a speleothem's names no entity.
        let entity = Some(shot);
        match &*self.common.res.facts().get(state).name {
            "minecraft:chorus_flower"
                if matches!(
                    p.kind,
                    ProjectileKind::Arrow { .. }
                        | ProjectileKind::SpectralArrow { .. }
                        | ProjectileKind::Snowball
                ) =>
            {
                // `ChorusFlowerBlock.onProjectileHit` supplies the projectile,
                // even when it has no owner, as the direct block's loot entity.
                let _ = self.destroy_block_by(lp, pos, Some(shot));
                return;
            }
            "minecraft:chorus_flower" => {}
            "minecraft:decorated_pot" => {
                let registry = &self.common.pack.assets.registry;
                let Some(mut pot) = registry.state(state).cloned() else {
                    return;
                };
                pot.properties.insert("cracked".into(), "true".into());
                let Ok(cracked) = registry.resolve(&pot) else {
                    return;
                };
                self.with_level(lp, |b, level, ticks| {
                    b.set_block(level, ticks, at, cracked, 260)
                });
            }
            _ => return,
        }
        let _ = self.destroy_block_by(lp, pos, entity);
    }

    /// Flush queued arrow sounds, particles, block reactions, drops, and shoot events.
    pub(in crate::game) fn flush_arrow_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        arrow: &mut Projectile,
    ) {
        let Some(at) = lp.common.lv.store.base(key).map(|b| b.position()) else {
            return;
        };
        let Some(a) = arrow.arrow.as_mut() else {
            return;
        };
        let (events, item) = (std::mem::take(&mut a.events), a.pickup_item.clone());
        for event in events {
            if event == sunrise_sim::entities::arrows::ArrowEvent::Drop {
                self.spawn_at_location(lp, at, f64::from(0.1f32), item.clone());
            } else if event == sunrise_sim::entities::arrows::ArrowEvent::ShootEvent {
                self.projectile_shoot_event(lp, arrow.owner, arrow.guest, at.components());
            } else {
                self.server_arrow_event(lp, at, event);
            }
        }
    }

    /// The rest of the tick of an arrow that hit an entity (`arrows::finish_entity_hit`).
    pub fn finish_arrow_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut arrow: Projectile,
        outcome: EntityHit,
    ) {
        let Some(mut flight) = self.projectile_flight(lp, key) else {
            return;
        };
        let keep = {
            let rain = self.arrow_rain(lp);
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            sunrise_sim::entities::arrows::finish_entity_hit(
                &mut arrow,
                sunrise_sim::entities::arrows::ArrowBody {
                    id: flight.id,
                    pos: &mut flight.pos,
                    vel: &mut flight.vel,
                    random: &mut flight.random,
                },
                &view.arrow_scene(&rain),
                outcome,
            )
        };
        self.commit_projectile_flight(lp, key, flight.pos, flight.vel, &flight.random, &arrow);
        self.flush_arrow_events(lp, key, &mut arrow);
        if keep {
            self.common
                .reinsert_continuing_projectile(&mut lp.common, key, arrow);
        } else if !lp.common.lv.bodies.projectiles.contains(key)
            && let Some(_id) = lp
                .common
                .lv
                .store
                .base(key)
                .filter(|b| !b.is_removed())
                .map(|b| b.id.get())
        {
            self.remove_projectile_row(lp, key);
            crate::game::record_departure!(
                lp.common.lv.dim(),
                _id,
                arrow.entity_type(),
                Some("discarded")
            );
        }
    }

    /// Dispatch the same crystal and dragon-part hit for arrows and mob tridents.
    pub(in crate::game) fn special_arrow_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        arrow: &mut Projectile,
        id: u32,
        amount: f32,
    ) -> EntityHit {
        let Some((shot, at)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|b| (b.id.get(), b.position()))
        else {
            return EntityHit::Refused;
        };
        let owner = self.resolved_projectile_owner(lp, arrow.owner, arrow.guest);
        let kind = self.common.projectile_damage_kind(arrow);
        let damage_type = self.projectile_damage_type(lp, arrow);
        // EndCrystal.hurtServer can push this arrow before its next hit or deflection.
        // Lend the contact state to the level walk, as for an impact callback.
        let crystal = self.common.is_crystal_id(&lp.common, id);
        if crystal {
            let mut contact = arrow.clone();
            std::mem::swap(
                &mut contact.attachment_lifetime,
                &mut arrow.attachment_lifetime,
            );
            lp.common.lv.bodies.projectiles.insert(key, contact);
        }
        let hit = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            game.hit_special_full(
                lp,
                id,
                amount,
                owner,
                arrow.guest,
                kind,
                Some(damage_type),
                Some(crate::game::dragon::DirectHit::from_projectile(
                    shot, at, arrow,
                )),
            )
        };
        let hurt = if !crystal
            && id >= SPECIAL
            && mod_api::__private::enabled_listened(mod_api::HookId::LivingDeath)
            && lp.pl.combat.0.attack().projectile != Some(shot as i32)
        {
            let attack = self.projectile_attack(lp, shot, arrow);
            self.with_attack(lp, attack, hit)
        } else {
            hit(self, lp)
        };
        if crystal {
            if !self.projectile_removal_pending(lp, shot)
                && let Some(live) = lp.common.lv.bodies.projectiles.remove(key)
            {
                *arrow = live;
            } else if let Some(a) = arrow.arrow.as_mut() {
                a.removed = true;
            }
        }
        match hurt {
            crate::game::dragon::Hurt::Landed { .. } => EntityHit::Hurt,
            crate::game::dragon::Hurt::Refused => EntityHit::Refused,
            crate::game::dragon::Hurt::Shrugged => {
                if let Some(a) = arrow.arrow.as_mut() {
                    a.ignite_for_seconds(1.0);
                }
                EntityHit::Refused
            }
        }
    }

    /// `setLastHurtMob` at the arrow/wind charge's onHitEntity site.
    pub(in crate::game) fn remember_projectile_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &Projectile,
        who: Who,
    ) {
        let target = match who {
            Who::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .map(|body| body.entity_id as u32),
            Who::Mob(id) => self.last_hurt_living_target(lp, id).map(|_| id),
        };
        match p.owner {
            Some(Who::Mob(id)) => self.remember_mob_target(lp, id, target),
            Some(Who::Player) => {
                if let Some(shooter) = self.projectile_player_owner_id(lp, p.guest) {
                    self.remember_player_projectile_target(lp, shooter, target);
                }
            }
            None => {
                // These living bodies can be assigned as owners, but the projectile's
                // combat shortcut (`Who`) only represents mobs and players.
                let Some(owner) = p
                    .owner_ref
                    .and_then(|owner| self.target_by_uuid(lp, owner.uuid()))
                else {
                    return;
                };
                match owner {
                    crate::game::commands::Target::Stand(id) => {
                        let lv = &mut lp.common.lv;
                        if let Some(key) = super::commands::entity_key_of(&lv.store, id)
                            && let (Some(stand), Some(base)) =
                                (lv.bodies.armor_stands.get_mut(key), lv.store.base(key))
                        {
                            stand.last_hurt_mob = target.map(|id| (id, base.tick_count as i32));
                        }
                    }
                    crate::game::commands::Target::Dragon(id) => {
                        let lv = &mut lp.common.lv;
                        if let Some(key) = super::commands::entity_key_of(&lv.store, id)
                            && let Some(dragon) =
                                lv.bodies.dragons.get_mut(key).filter(|d| d.id == id)
                        {
                            dragon.last_hurt_mob = target.map(|id| (id, dragon.ticks));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// A projectile's hit, landed in the attack of its owner.
    pub fn projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
    ) -> Result<()> {
        self.projectile_hit_deferring_player_arrow(lp, key, p, hit, None)
    }
    pub(in crate::game) fn projectile_hit_deferring_player_arrow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
        deferred: Option<&mut Option<LandedPlayerArrow>>,
    ) -> Result<()> {
        let Some(shot) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return Ok(());
        };
        let attack = self.projectile_attack(lp, shot, p);
        let result = self.with_attack(lp, attack, |g, lp| {
            g.projectile_hit_landed(lp, key, p, hit, deferred)
        });
        self.settle_dealt_absorbed(lp, p.owner == Some(Who::Player));
        result?;
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
        {
            self.settle_mob_hurt(lp, id);
        }
        // The hit's hurt teleports an enderman or a shulker now (`hurtServer`).
        self.settle_hurt_teleports(lp)
    }
    pub(in crate::game) fn resume_guest_arrow_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        landed: LandedPlayerArrow,
    ) {
        let LandedPlayerArrow {
            victim,
            shot,
            attack,
            arrow,
        } = landed;
        self.shot_post_attack_against(
            lp,
            &arrow,
            victim,
            "minecraft:player",
            &attack,
            "minecraft:arrow",
        );
        self.guest_hit_by(lp, conn, |g, lp| {
            g.with_attack(lp, attack, |g, lp| {
                g.arrow_post_hurt_effects(lp, &arrow, shot, Who::Player)
            });
        });
    }

    /// `Snowball`/`ThrownEgg.onHit`: entity event 3 for the guests, before the
    /// projectile is discarded (the clients lose it when the tracker next runs).
    pub(in crate::game) fn thrown_break_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
    ) {
        if id != 0 {
            self.lan_entity_event(lp, id as i32, 3, at);
        }
    }

    /// `SnowGolem.mobInteract` and `Bogged.mobInteract` with shears: the
    /// pumpkin or the mushrooms come off (the shearing loot table), the shear
    /// game event is posted and the tool takes one damage.
    pub(in crate::game) fn interact_shear_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        shears: bool,
    ) -> bool {
        let lv = &lp.common.lv;
        let (Some(m), Some(base), Some(synced)) = (
            lv.bodies.mobs.get(key),
            lv.store.base(key),
            mob_synced_ref(&lv.store, key),
        ) else {
            return false;
        };
        if !shears || !synced.alive() || synced.species().and_then(|s| s.sheared()).unwrap_or(false)
        {
            return false;
        }
        let (sound, table, height) = match m.species() {
            Species::SnowGolem => (
                "minecraft:entity.snow_golem.shear",
                "minecraft:shearing/snow_golem",
                m.eye_height(),
            ),
            Species::Bogged => (
                "minecraft:entity.bogged.shear",
                "minecraft:shearing/bogged",
                f64::from(m.height()),
            ),
            _ => return false,
        };
        let at = base.position();
        let mob = (
            base.id.get(),
            sunrise_gameplay_common::game::native_hooks::mob_kind(m),
        );
        let tool = self.common.held(&lp.common).cloned();
        // shear: level.playSound(null, this, sound, PLAYERS, 1, 1).
        let shear =
            LevelSound::new(sound, [at.x, at.y, at.z], 1.0, 1.0).in_source(SoundSource::Players);
        self.play_bound_sound(shear, mob.0, None);
        self.with_mob_synced(lp, key, |w| {
            if let Some(species) = w.species_mut() {
                species.set_sheared(true);
            }
        });
        let mut stacks = self.sequence_loot(lp, table, table, tool.as_ref());
        let origin = [at.x, at.y, at.z];
        let player = Some(self.native_acting_id(lp));
        self.native_use_drops(
            lp,
            table,
            origin,
            None,
            Some((mob.0, &mob.1)),
            player,
            tool.as_ref(),
            &mut stacks,
        );
        for stack in stacks {
            self.spawn_at_location(lp, at, height, stack);
        }
        let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
        self.post_game_event(lp, "minecraft:shear", [at.x, at.y, at.z], ctx);
        self.damage_held_tool(lp);
        true
    }
    /// `ItemStack.hurtAndBreak(1, ...)` on the held tool: Unbreaking, break sound and stat.
    pub(in crate::game) fn damage_held_tool(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.damage_held(lp, 1);
    }
    /// `Mob.checkAndHandleImportantInteractions` with a spawn egg of mob
    /// `index`'s own kind (`SpawnEggItem.spawnOffspringFromSpawnEgg`): a baby
    /// at the mob's feet, taking the parent's variant as `getBreedOffspring`
    /// does, and one egg used. False (PASS) when the mob has no baby form.
    pub(in crate::game) fn spawn_egg_offspring(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(stack) = self.common.held(&lp.common).cloned() else {
            return false;
        };
        let lv = &lp.common.lv;
        let (Some(parent), Some(parent_base), Some(parent_synced)) = (
            lv.bodies.mobs.get(key),
            lv.store.base(key),
            mob_synced_ref(&lv.store, key),
        ) else {
            return false;
        };
        if !parent_synced.alive()
            || !self.is_spawn_egg(&stack)
            || sunrise_sim::block_entity_item::item_entity_data(&stack, self.common.res.items())
                .is_none_or(|data| data.kind != parent.kind.id)
            || self.common.ui.difficulty == 0 && !parent.kind.allowed_in_peaceful()
            || !sunrise_sim::mobs::species::can_be_a_baby(parent.species())
            // WanderingTrader.getBreedOffspring returns null: no offspring, the
            // click carries on to trading.
            || parent.species() == Species::WanderingTrader
        {
            return false;
        }
        let (kind, at) = (parent.kind.id.clone(), parent_base.position().components());
        let (species, variant, color) =
            (parent.species(), parent.extra.variant, parent.extra.color);
        let (wolf_variant, pig_variant, cow_variant, chicken_variant) = parent_synced
            .species()
            .map(|s| {
                (
                    s.wolf_variant(),
                    s.pig_variant(),
                    s.cow_variant(),
                    s.chicken_variant(),
                )
            })
            .unwrap_or_default();
        // `MushroomCow.getBreedOffspring(level, this)`: the egg's mate is the
        // parent itself, so the colour always rolls `nextInt(1024) == 0` to
        // flip, and every other roll spends the coin flip that can only pick
        // that same colour again. Both come from the parent's own random.
        let variant = if species == Species::Mooshroom {
            let Some(flipped) = lp.common.lv.bodies.mobs.get_mut(key).map(|parent| {
                if parent.random.next_int_bound(1024).unwrap_or(1) == 0 {
                    if variant == 1 { 0 } else { 1 }
                } else {
                    let _ = parent.random.next_boolean();
                    variant
                }
            }) else {
                return false;
            };
            flipped
        } else {
            variant
        };
        let Some(target) = self.mob_view(lp, key) else {
            return false;
        };
        // SpawnEggItem.spawnOffspringFromSpawnEgg: `type.create(level, SPAWN_ITEM_USE)`
        // creates the baby without finalizeSpawn, and `snapTo(pos, 0, 0)` faces
        // it south without a level-random draw.
        let Some(child) = self.create_mob_reason(lp, &kind, at, false, SpawnSite::Raw, Some(0.0))
        else {
            return false;
        };
        let Some(joined) = self.insert_spawned_mob(lp, child) else {
            return false;
        };
        let id = joined.id;
        if let Some(child_key) = self.mob_key_by_id(lp, id) {
            self.with_mob_turn(lp, child_key, |t| {
                sunrise_sim::mobs::finalize::spawn_egg_offspring(
                    t.mob, t.base, t.synced, species, variant, color,
                );
                if let Some(slots) = t.synced.species_mut() {
                    if let Some(v) = wolf_variant {
                        slots.set_wolf_variant(v);
                    }
                    if let Some(v) = pig_variant {
                        slots.set_pig_variant(v);
                    }
                    if let Some(v) = cow_variant {
                        slots.set_cow_variant(v);
                    }
                    if let Some(v) = chicken_variant {
                        slots.set_chicken_variant(v);
                    }
                }
            });
        }
        self.lan_add_joined_batch(lp, &joined.keys);
        // `Mob.checkAndHandleImportantInteractions` then calls
        // `onOffspringSpawnedFromEgg`: `Fox`'s makes the baby trust the player
        // who used the egg (a fox egg used on a block trusts nobody).
        if species == Species::Fox {
            let spawner = self.acting_player_uuid(lp);
            if let Some(child_key) = self.mob_key_by_id(lp, id) {
                self.with_mob_synced(lp, child_key, |w| {
                    sunrise_sim::mobs::fox::add_trusted_entity(w, spawner);
                });
            }
        }
        self.trigger_item_entity(
            lp,
            "minecraft:player_interacted_with_entity",
            &stack,
            &target,
        );
        self.consume_held(lp);
        // `Mob.interact`: the egg's `SUCCESS_SERVER` consumes the click, so the
        // interaction posts `ENTITY_INTERACT` with the player, at the mob.
        let ctx = self.who_context(lp, Some(Who::Player), None);
        self.post_game_event(lp, "minecraft:entity_interact", at, ctx);
        true
    }
    /// `SpawnEggItem.use`: the SOURCE_ONLY ray must hit a liquid block.
    pub(in crate::game) fn spawn_egg_fluid_hit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<sunrise_gameplay_common::game::Hit> {
        let hit = self.bucket_hit(lp)?;
        matches!(
            &*self.block_name(lp, hit.pos),
            "minecraft:water" | "minecraft:lava"
        )
        .then_some(hit)
    }

    /// `EntityType.updateCustomEntityTag`: the egg's `minecraft:entity_data` on
    /// the mob it spawned, once the guards let it through, as
    /// `TypedEntityData.loadInto`: the mob's own compound, the data merged over
    /// it, loaded back into the same mob (`/data merge entity`'s loader).
    pub(in crate::game) fn apply_spawn_egg_entity_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        data: &sunrise_sim::block_entity_item::ItemEntityData<'_>,
    ) {
        use sunrise_core::nbt::Tag;
        // A type-only component has no custom fields to apply.
        if data.compound.len() == 1 || !self.acting_player_is_op(lp) && data.op_only() {
            return;
        }
        let Some(key) = self
            .mob_and_base(lp, id)
            .filter(|(_, m, _)| m.kind.id == data.kind)
            .map(|(key, _, _)| key)
        else {
            return;
        };
        if let Tag::Compound(mut tag) = self.mob_tree_nbt(lp, key) {
            sunrise_sim::data_cmd::merge_compound(&mut tag, data.compound);
            // Nothing to report: the mob's own compound always loads back.
            let _ = self.apply_entity_nbt(
                lp,
                crate::game::commands::Target::Mob(id),
                Tag::Compound(tag),
            );
        }
    }
}

include!("mob_query_hooks.rs");

impl crate::game::ServerGame<'_> {
    /// `EventHooks.canEntityGrief(level, entity)`: the `mob_griefing` rule,
    /// which a mod may change for `entity` (`EntityMobGriefingEvent`). No
    /// entity: the rule alone, as NeoForge.
    pub fn can_entity_grief(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: Option<u32>,
    ) -> bool {
        let rule = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        entity.map_or(rule, |entity| self.entity_grief(lp, entity, rule))
    }
    /// Whether a large fireball's blast lights fire (`LargeFireball.onHit`):
    /// [`Self::can_entity_grief`] for its owner, as `getOwner()` gives it. That
    /// is the mob that shot it, or the player who owns it (the guest on `guest`,
    /// else the player in place). An owner that is gone, or none, reads the rule.
    pub fn large_fireball_fire(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> bool {
        self.can_entity_grief(
            lp,
            match owner {
                Some(Who::Mob(id)) => Some(id),
                Some(Who::Player) => self
                    .player_entity_id_by_connection(lp, guest)
                    .map(|id| id as u32),
                None => None,
            },
        )
    }
    /// Whether a mod may answer `can_entity_grief` differently from the rule:
    /// the sites that skip their whole work while griefing is off skip it only
    /// when no mod listens.
    pub(in crate::game) fn grief_hooked(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityMobGriefing)
    }
    /// [`Self::can_entity_grief`] for `entity`, with the rule already read.
    pub(in crate::game) fn entity_grief(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: u32,
        rule: bool,
    ) -> bool {
        if !self.grief_hooked() {
            return rule;
        }
        let Some(entity) = self.server_mint_entity(lp, entity) else {
            return rule;
        };
        let mut can_grief = rule;
        self.native_entity_mob_griefing(lp, entity, &mut can_grief);
        can_grief
    }
}

impl<'a> crate::game::server_side::ServerAtRef<'a, '_> {
    /// The level as server arrows see it.
    pub fn arrow_scene<'s>(
        &'s self,
        rain: &'s dyn Fn(BlockPos) -> bool,
    ) -> sunrise_sim::entities::arrows::ArrowScene<'s, 's>
    where
        'a: 's,
    {
        self.g.common.arrow_scene_with(
            &self.lp.common,
            rain,
            self.g
                .grief_hooked()
                .then_some(self as &dyn sunrise_sim::mobs::MobHooks),
            self,
        )
    }
}

impl sunrise_sim::entities::arrows::OwnerLookup for crate::game::server_side::ServerAtRef<'_, '_> {
    fn non_player_entity(&self, uuid: [i32; 4]) -> bool {
        let found = self
            .g
            .target_by_uuid(self.lp, sunrise_sim::lan::playerdata::ints_uuid(uuid));
        !matches!(
            found,
            None | Some(
                crate::game::commands::Target::Player | crate::game::commands::Target::Guest(_)
            )
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "pending_birth_matrix_tests_server.rs"]
pub mod pending_birth_matrix_tests;

#[cfg(test)]
#[path = "death_loot_context_tests_server.rs"]
pub(in crate::game) mod death_loot_context_tests;

#[cfg(test)]
#[path = "vehicle_loot_tests.rs"]
pub(in crate::game) mod vehicle_loot_tests;

#[cfg(any(test, feature = "test-support"))]
#[path = "projectile_targets_tests_server.rs"]
pub mod projectile_targets_tests;

use crate::game::server_side::native_projectiles::ProjectileSnapshot;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::creatures::world_view::WorldViewExt as _;

use sunrise_gameplay_common::game::end_common::EndGameExt as _;

use sunrise_gameplay_common::game::weather::WeatherGameExt as _;

/// The side data `despawn_check` never reads, so the unheard-hook despawn path lends a world without building the game's side.
struct DespawnSide<'a>(&'a sunrise_world::damage_source::Catalog);

impl sunrise_sim::motion::SideLevel for DespawnSide<'_> {
    fn is_raining_at(&self, _: &sunrise_level::world::World, _: BlockPos) -> bool {
        false
    }
    fn enabled_features(&self) -> &Arc<[String]> {
        static FEATURES: std::sync::LazyLock<Arc<[String]>> =
            std::sync::LazyLock::new(Arc::default);
        &FEATURES
    }
    fn tag_items(&self) -> Option<&sunrise_items::items::Items> {
        None
    }
    fn damage_types(&self) -> &sunrise_world::damage_source::Catalog {
        self.0
    }
    fn block_entity(
        &self,
        _: &sunrise_level::world::World,
        _: BlockPos,
    ) -> Option<mod_api::BlockEntityRef> {
        None
    }
    fn block_entity_data(
        &self,
        _: &sunrise_level::world::World,
        _: &sunrise_world::registry::BlockRegistry,
        _: mod_api::BlockEntityRef,
    ) -> Option<mod_api::Compound> {
        None
    }
}

#[cfg(test)]
mod projectile_block_effects_tests;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static PROJECTILE_HANDBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-support"))]
pub use borrowed_tick::BORROWED_MOB_YIELDS;

#[cfg(test)]
mod unregistered_kind_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_resident_game;
    use mod_api::__private::parts_installation::entity_type_key;
    use sunrise_sim::mobs::sensor_scan_tests;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, u128_to_uuid};
    use sunrise_sim::store::classes_generated::{KIND_COUNT, LivingEntityC};
    use sunrise_sim::store::entity_store::FamilyBody;

    #[test]
    #[ignore = "daily"]
    fn an_unregistered_mob_kind_is_admitted_as_a_mob_whose_synced_write_reaches_the_wire() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let modded = entity_type_key(KIND_COUNT as u32);
                let mut mob = Mob::new(sensor_scan_tests::kind(), 0.0);
                Arc::make_mut(&mut mob.kind).type_key = modded;
                let base = EntityBase::new(
                    mod_api::EntityId::new(1).expect("a non-zero id"),
                    modded,
                    u128_to_uuid(1),
                    Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                let cold = sunrise_sim::store::cold::ColdBase::with_random(
                    sunrise_sim::save::Constructed::fresh().random,
                );
                let key = game.admit_new_mob(lp, base, cold, mob);
                assert!(matches!(
                    lp.common.lv.store.body(key),
                    Some(FamilyBody::Mob(_))
                ));
                let rest = lp.common.lv.store.level_at_rest().expect("no open edit");
                lp.common
                    .lv
                    .store
                    .clear_synced_dirty_at_rest(ServerOccupant::Entity(key), &rest);
                game.with_mob_synced(lp, key, |w| w.set_health(5.0))
                    .expect("the mob is live");
                let mut entries = Vec::new();
                sunrise_sim::lan::track::pack_entity_dirty(&lp.common.lv.store, key, &mut entries);
                let dirty: Vec<u8> = entries.iter().map(|e| e.index).collect();
                assert!(dirty.contains(&LivingEntityC::DATA_HEALTH_ID.index()));
            });
        });
    }
}
