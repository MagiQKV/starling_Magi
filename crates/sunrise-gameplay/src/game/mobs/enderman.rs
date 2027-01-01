//! Enderman leave-block attempts need the authoritative block simulation.
use crate::game::ServerGame;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
use sunrise_game_data::Result;
use sunrise_sim::mobs::{MobSyncedWork, Species, mob_synced_ref};
use sunrise_sim::store::{
    key::EntityKey,
    query::{QueryControl, QueryHit, QueryRoute},
};
use sunrise_world::{
    level::{LevelAccess, flags},
    registry::BlockStateId,
};

/// An entity's box (`EntityDimensions.makeBoundingBox`): `width` wide and
/// `height` tall, standing on `feet`.
fn point_box(feet: [f64; 3], width: f64, height: f64) -> Aabb {
    Aabb::new(
        Vec3::new(feet[0] - width / 2.0, feet[1], feet[2] - width / 2.0),
        Vec3::new(
            feet[0] + width / 2.0,
            feet[1] + height,
            feet[2] + width / 2.0,
        ),
    )
}

/// The store key of enderman `id` that is not removed (and alive when `alive`) and still carries `carried`.
fn carrying_enderman(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
    carried: BlockStateId,
    alive: bool,
) -> Option<EntityKey> {
    let (key, m, base) = game.mob_and_base(lp, id)?;
    let synced = mob_synced_ref(&lp.common.lv.store, key)?;
    let held = synced
        .species()
        .and_then(|s| s.carried())
        .flatten()
        .map(|s| BlockStateId(s.0 as u32));
    (!base.is_removed()
        && (!alive || synced.alive())
        && m.species() == Species::Enderman
        && held == Some(carried))
    .then_some(key)
}

impl ServerGame<'_> {
    /// `Enderman.hurtServer` teleports inside the hurt (`teleport()`,
    /// `repeatedlyTryToTeleport()`), and so does `Shulker.hurtServer`
    /// (`teleportSomewhere()`, `hitByShulkerBullet()`). `Mob::damage` has no
    /// world, so it leaves them pending (an enderman's tries in `counter2`, a
    /// shulker's flags); a hurt the game layer deals runs them here, right
    /// after it, not on the mob's next AI step.
    pub fn settle_hurt_teleports(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let lv = &lp.common.lv;
        let pending: Vec<u32> = lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| {
                (m.species() == Species::Enderman && m.extra.counter2 > 0)
                    || sunrise_sim::mobs::shulker::teleport_pending(m)
            })
            .filter_map(|(key, _)| lv.store.base(key).map(|base| base.id.get()))
            .collect();
        for id in pending {
            // What `LivingEntity.hurtServer` raised comes first: the hurt sound, `InfestedMobEffect.onMobHurt`'s silverfish.
            let Some(key) = self.mob_key_by_id(lp, id) else {
                continue;
            };
            let hurt = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .map(|m| std::mem::take(&mut m.outbox))
                .unwrap_or_default();
            if !hurt.is_empty() {
                self.handle_mob_events(lp, hurt)?;
            }
            let Some(key) = self.mob_key_by_id(lp, id) else {
                continue;
            };
            let shulker = lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(|m| m.species() == Species::Shulker);
            // A shulker's teleport reads every mob around it, itself included; an enderman's reads only blocks.
            let uuid = self.common.level.player_uuid;
            let lv = &lp.common.lv;
            let rides = self.mob_rides(lp);
            let others: Vec<_> = if shulker {
                lv.bodies
                    .mobs
                    .iter()
                    .filter_map(|(other, m)| {
                        Some(m.seen(
                            lv.store.base(other)?,
                            mob_synced_ref(&lv.store, other)?,
                            &rides,
                            uuid,
                            self.items(),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let Some(mut base) = lv.store.base(key).copied() else {
                continue;
            };
            let Some(mut synced) = lv
                .store
                .cold(key)
                .zip(lv.store.body(key))
                .and_then(|(cold, body)| MobSyncedWork::lend(&base, cold, body))
            else {
                continue;
            };
            // The world is read while the mob moves: take its body out, then put it back.
            let Some(mut mob) = lp.common.lv.bodies.mobs.remove(key) else {
                continue;
            };
            let from = base.position();
            let mut events = Vec::new();
            // `hitByShulkerBullet` draws its crowding check from the level's random.
            let mut level_random = lp.common.lv.world.random.get().clone();
            {
                let mob_at = crate::game::server_side::ServerAtRef {
                    g: &*self,
                    lp: &*lp,
                };
                let world = mob_at.mob_world_base(&others);
                if shulker {
                    sunrise_sim::mobs::shulker::run_pending_teleports(
                        &mut mob,
                        &mut base,
                        &mut synced,
                        &world,
                        &mut level_random,
                        &mut events,
                    );
                } else {
                    sunrise_sim::mobs::enderman::run_pending_teleports(
                        &mut mob,
                        &mut base,
                        synced.read(),
                        &world,
                        &mut events,
                    );
                }
            }
            *lp.common.lv.world.random.get_mut() = level_random;
            let to = base.position();
            lp.common.lv.bodies.mobs.insert(key, mob);
            self.commit_base(lp, key, &base);
            if shulker {
                self.with_mob_synced(lp, key, |w| *w = synced);
            }
            // The hurt's teleport (`teleportTo`) is one position update, told at once.
            self.entity_section_moved(lp, id, Some(from.components()), to.components());
            self.handle_mob_events(lp, events)?;
        }
        Ok(())
    }
    /// `EndermanLeaveBlockGoal.tick`: normalize, check, place, post
    /// BLOCK_PLACE with the enderman and the placed state, then clear.
    pub fn enderman_place_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        pos: [i32; 3],
        carried: BlockStateId,
        occupants: &[Aabb],
    ) -> Result<()> {
        // Runtime ids identify the actual mob in this level. An obsolete attempt
        // must not clear another mob's hand or a subsequently changed stack.
        if carrying_enderman(self, lp, mob, carried, true).is_none() {
            return Ok(());
        }
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let area = Aabb::new(
            Vec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])),
            Vec3::new(
                f64::from(pos[0] + 1),
                f64::from(pos[1] + 1),
                f64::from(pos[2] + 1),
            ),
        );
        let entity_in_cube = self.non_mob_entity_meets(lp, area);
        struct Candidate {
            state: BlockStateId,
            target: BlockStateId,
            below: BlockStateId,
        }
        let candidate = self.with_level(lp, |b, level, ticks| {
            let target = level.block_state(at);
            let below = level.block_state(at.offset(0, -1, 0));
            // Must run even when eligibility fails: updateShape can schedule
            // ticks and invoke native hooks on the real level.
            let state = b.update_from_neighbour_shapes(level, ticks, at, carried);
            let support = level.facts.get(below);
            if !level.facts.is_air(target)
                || level.facts.is_air(below)
                || &*support.name == "minecraft:bedrock"
                || !support.full_collision
                || !b.can_survive(level, ticks, at, state)
                || occupants.iter().any(|bounds| bounds.intersects(area))
                || entity_in_cube
            {
                return None;
            }
            Some(Candidate {
                state,
                target,
                below,
            })
        });
        let Some(candidate) = candidate else {
            return self.server_process_level_events(lp);
        };
        // Keep the fork's entity_place veto, with the normalized state. A cancel
        // leaves the original carried block intact, even when it normalized to AIR.
        if self.place_canceled(lp, mob, at, candidate.state, candidate.below, None) {
            return self.server_process_level_events(lp);
        }
        // A listener can change the candidate's blocks or the mob. Refuse that
        // stale attempt instead of overwriting its writes or normalizing twice.
        let kind = carrying_enderman(self, lp, mob, carried, true)
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .map(|m| m.kind.id.clone());
        let Some(kind) = kind else {
            return self.server_process_level_events(lp);
        };
        if lp.common.lv.world.block(pos[0], pos[1], pos[2]) != candidate.target
            || lp.common.lv.world.block(pos[0], pos[1] - 1, pos[2]) != candidate.below
        {
            return self.server_process_level_events(lp);
        }
        let facts = self.common.res.facts();
        let from = facts.get(candidate.target).name.clone();
        let to = facts.get(candidate.state).name.clone();
        // AIR is a legitimate normalized state. setBlock may report no
        // change for it; the eligible operation still empties the hand.
        let changed = self.with_level(lp, |b, level, ticks| {
            b.set_block(level, ticks, at, candidate.state, flags::UPDATE_ALL)
        });
        self.post_block_game_event(
            lp,
            "minecraft:block_place",
            pos,
            Some(sunrise_sim::mobs::Who::Mob(mob)),
            Some(candidate.state),
        );
        if let Some(key) = carrying_enderman(self, lp, mob, carried, false) {
            self.with_mob_synced(lp, key, |w| {
                if let Some(species) = w.species_mut() {
                    species.set_carried(None);
                }
            });
        }
        self.server_process_level_events(lp)?;
        if changed {
            self.native_entity_change_block(lp, mob, &kind, pos, &from, &to);
        }
        Ok(())
    }
    /// The rest of `Level.getEntities(enderman, box)` past the mobs the goal
    /// saw: whether a player who is not a spectator (`NO_SPECTATORS`) or any
    /// other entity has a box meeting `area`.
    fn non_mob_entity_meets(&self, lp: &crate::game::server_side::ServerTurn, area: Aabb) -> bool {
        let boxed = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
        };
        let spectator = self.common.spectator(&lp.common);
        let player = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| !spectator)
            .map(|p| {
                point_box(
                    [p.position.x, p.position.y, p.position.z],
                    f64::from(p.dimensions.width),
                    f64::from(p.dimensions.height),
                )
            });
        let lv = &lp.common.lv;
        let mut met = false;
        lv.store
            .visit(area, QueryRoute::Untyped { except: None }, |hit| {
                if let QueryHit::Occupant(o) = hit
                    && o.entity_key()
                        .is_some_and(|key| lv.bodies.mobs.contains(key))
                {
                    return QueryControl::Continue;
                }
                met = true;
                QueryControl::Stop
            });
        if met {
            return true;
        }
        let mut guest_boxes = Vec::new();
        self.lan_block_trigger_boxes_into(lp, &mut guest_boxes);
        player
            .into_iter()
            .chain(guest_boxes.into_iter().map(boxed))
            .any(|b| b.intersects(area))
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
