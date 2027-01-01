//! Allays on the logical side: the allay's tick, its liked player and its delivery, on `MobLevel`.
use crate::mob_level::{MobLevel, dropped_in};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::ItemEntity,
    mobs::{Mob, Species, allay, mob_read},
    store::{
        column::SlotColumn, entity_store::EntityStore, key::EntityKey, occupant::ServerOccupant,
    },
};

/// A player an allay can like: where they stand and where their eyes are.
pub struct AllayPlayer {
    pub position: Vec3,
    pub eye: [f64; 3],
    pub spectator: bool,
}

/// One read-only view of the level for a whole sensor scan: the store, mobs, dropped items and `LivingEntity.hasLineOfSight`.
pub struct SightView<'a> {
    pub store: &'a EntityStore<ServerOccupant>,
    pub mobs: &'a SlotColumn<Mob>,
    pub dropped: &'a SlotColumn<ItemEntity>,
    pub line_of_sight: &'a dyn Fn(Vec3, Vec3) -> bool,
}

/// What the allay tick calls beyond `MobLevel`.
pub trait AllayLevel: MobLevel {
    /// The UUID of the host's own player, if the level has one.
    fn level_player_uuid(&self) -> Option<[i32; 4]>;
    /// The host's own player (`ServerLevel.getPlayers` first), none for a server without one.
    fn host_player(&self) -> Option<AllayPlayer>;
    /// The guest in the level with this UUID who is not a spectator (`lan_present`).
    fn guest_player(&self, uuid: [i32; 4]) -> Option<AllayPlayer>;
    /// The level's dimension id.
    fn dimension_id(&self) -> &'static str;
    /// `LevelSound` bound to mob `key`, as `Level.playSound(null, mob, ...)`.
    fn play_mob_bound_sound(
        &mut self,
        key: EntityKey,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        except_actor: bool,
    );
    /// Runs `scan` on one `SightView` of the level.
    fn with_sight_view<R>(&self, scan: impl FnOnce(SightView<'_>) -> R) -> R;
    /// The mod and advancement trigger for each player in the level with this UUID who is not a spectator.
    fn trigger_block(&mut self, uuid: [i32; 4], name: &str, pos: [i32; 3], stack: &ItemStack);
    /// `new ItemEntity(level, x, y, z, stack, dx, dy, dz)`.
    fn spawn_item(
        &mut self,
        stack: ItemStack,
        position: [f64; 3],
        velocity: [f64; 3],
        pickup_delay: i32,
    );
}

pub fn tick_allays(level: &mut impl AllayLevel) {
    let griefing = level.mob_griefing();
    let allays: Vec<EntityKey> = level.parts().mobs.species_keys(Species::Allay);
    for key in allays {
        if !level.was_ticked(key) {
            continue;
        }
        let (id, pos, held, loots, no_ai, bounds, eye_y) = {
            let p = level.parts();
            let Some(r) = mob_read(p.mobs, p.store, key) else {
                continue;
            };
            let (m, base) = (r.mob, r.base);
            if !r.synced.alive() {
                continue;
            }
            (
                base.id.get(),
                base.position(),
                m.extra.main_hand_stack().cloned(),
                m.can_pick_up_loot(),
                r.synced.no_ai(),
                m.bounds(base),
                m.eye_y(base),
            )
        };
        // The dance follows the jukebox events the allay hears (`mob_listen`), `Allay.tick` and `aiStep`.
        let Some(held) = held else {
            if let Some(m) = level.parts().mobs.get_mut(key) {
                m.extra.point = None;
            }
            continue;
        };
        // `Mob.aiStep`'s looting loop asks for no AI: `canPickUpLoot` and mob_griefing gate it.
        let wants = loots && level.entity_grief(id, griefing);
        let reach = allay::pickup_reach(bounds);
        let eye = Vec3::new(pos.x, eye_y, pos.z);
        // Without AI only the looting loop runs: it takes an equal drop already in `getPickupReach`.
        let wanted = if !wants {
            None
        } else if no_ai {
            let p = level.parts();
            let Some(m) = p.mobs.get(key) else {
                continue;
            };
            p.dropped_in(reach).into_iter().find(|&near| {
                p.dropped
                    .get(near)
                    .zip(p.store.base(near))
                    .is_some_and(|(e, at)| {
                        e.pickup_delay == 0
                            && allay::considers_item_equal(&held, &e.stack)
                            && room(m, &e.stack) > 0
                            && reach.contains(at.position())
                    })
            })
        } else {
            // The sensor looks in the allay's box grown by (32, 16, 32).
            let area = bounds.inflate(Vec3::new(32.0, 16.0, 32.0));
            level.with_sight_view(|v| {
                let m = v.mobs.get(key)?;
                dropped_in(v.store, v.dropped, area)
                    .into_iter()
                    .filter_map(|near| {
                        Some((near, v.dropped.get(near)?, v.store.base(near)?.position()))
                    })
                    .filter(|(_, e, _)| {
                        e.pickup_delay == 0
                            && allay::considers_item_equal(&held, &e.stack)
                            && room(m, &e.stack) > 0
                    })
                    .map(|(near, _, at)| (near, at.distance_squared(pos), at))
                    .filter(|(_, d, _)| *d < 32.0 * 32.0)
                    // ItemEntity's eye height is 0.2125.
                    .filter(|(_, _, at)| {
                        (v.line_of_sight)(eye, Vec3::new(at.x, at.y + 0.2125, at.z))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(near, _, _)| near)
            })
        };
        let Some(item_key) = wanted else {
            if let Some(m) = level.parts().mobs.get_mut(key) {
                m.extra.point = None;
            }
            // `GiveInventoryToLookTargetPlayer` is the brain's too.
            if !no_ai {
                allay_deliver(level, key);
            }
            continue;
        };
        let p = level.parts();
        let (Some(e), Some(base)) = (p.dropped.get(item_key), p.store.base(item_key)) else {
            continue;
        };
        let item_at = base.position();
        if reach.contains(item_at) {
            let item = e.clone();
            let Some(m) = p.mobs.get_mut(key) else {
                continue;
            };
            let max = m.kind.inventory_stack_limit(&e.stack);
            let take = m.extra.allay.as_mut().unwrap().add(e.stack.clone(), max);
            level.take(id, item_key, &item);
            let p = level.parts();
            let Some(e) = p.dropped.get_mut(item_key) else {
                continue;
            };
            e.stack.count -= take;
            if e.stack.count == 0 {
                level.discard_item(item_key);
            } else if take > 0 {
                level.sync_item_stack(item_key);
            }
            if let Some(m) = level.parts().mobs.get_mut(key) {
                m.extra.point = None;
            }
        } else if let Some(m) = p.mobs.get_mut(key) {
            m.extra.point = Some([item_at.x, item_at.y, item_at.z]);
        }
    }
}

/// The UUID of the player an allay likes (`LIKED_PLAYER`).
fn allay_liked_uuid(level: &mut impl AllayLevel, key: EntityKey) -> [i32; 4] {
    let owner = level.parts().mobs.get(key).and_then(|m| m.extra.owner);
    // An allay saved before its player was kept belongs to the host.
    owner
        .filter(|u| *u != [0, 0, 0, 1])
        .or(level.level_player_uuid())
        .unwrap_or([0, 0, 0, 1])
}

/// `AllayAi.getLikedPlayer`: the host or a guest of the level by UUID, not a spectator, within 64 blocks.
fn allay_liked_player(level: &mut impl AllayLevel, key: EntityKey) -> Option<Vec3> {
    let (tame, mob_position) = {
        let p = level.parts();
        let (m, base) = (p.mobs.get(key)?, p.store.base(key)?);
        (m.extra.tame, base.position())
    };
    if !tame {
        return None;
    }
    let uuid = allay_liked_uuid(level, key);
    let host = level
        .host_player()
        .filter(|p| !p.spectator && level.level_player_uuid().unwrap_or([0, 0, 0, 1]) == uuid)
        .map(|p| (p.position, p.eye));
    let found = host.or_else(|| level.guest_player(uuid).map(|p| (p.position, p.eye)));
    // The 64-block search uses the feet; the deposit point is the eyes (`new EntityTracker(player, true)`).
    found
        .filter(|(feet, _)| feet.distance_squared(mob_position) < 64.0 * 64.0)
        .map(|(_, eye)| Vec3::new(eye[0], eye[1], eye[2]))
}

/// How many of `stack` the allay's inventory still takes.
fn room(m: &Mob, stack: &ItemStack) -> u32 {
    m.extra
        .allay
        .as_ref()
        .map_or(0, |st| st.room(stack, m.kind.inventory_stack_limit(stack)))
}

/// `GoAndGiveItemsToTarget` / `AllayAi.throwItem`: within 3 blocks of the deposit, one item a tick, then a pickup pause.
fn allay_deliver(level: &mut impl AllayLevel, key: EntityKey) {
    if level
        .parts()
        .mobs
        .get(key)
        .and_then(allay::inventory)
        .is_none()
    {
        return;
    }
    // AllayAi.getItemDepositPosition: the liked note block, else the player.
    let dimension = level.dimension_id();
    let noteblock = {
        let p = level.parts();
        let (Some(m), Some(base)) = (p.mobs.get_mut(key), p.store.base(key)) else {
            return;
        };
        allay::noteblock_deposit(m, base, dimension, |at| {
            &*p.facts.get(p.world.block(at[0], at[1], at[2])).name == "minecraft:note_block"
        })
    };
    let player = allay_liked_player(level, key);
    let (target, item, from, d, id) = {
        let p = level.parts();
        let (Some(m), Some(base)) = (p.mobs.get(key), p.store.base(key)) else {
            return;
        };
        let at = base.position();
        let target = match noteblock {
            Some(deposit) => Vec3::new(deposit[0], deposit[1], deposit[2]),
            None => match player.filter(|_| m.extra.tame) {
                Some(player) => player,
                None => return,
            },
        };
        let eye = Vec3::new(at.x, m.eye_y(base), at.z);
        if target.distance_squared(eye) >= 9.0 {
            return;
        }
        let Some(item) = allay::inventory(m).cloned() else {
            return;
        };
        // BehaviorUtils.throwItem: the vector runs from the allay's feet.
        (
            target,
            item,
            [at.x, at.y + m.eye_height() - 0.2, at.z],
            [target.x - at.x, target.y + 1.0 - at.y, target.z - at.z],
            base.id.get(),
        )
    };
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
    let v = [d[0] / len * 0.2, d[1] / len * 0.3, d[2] / len * 0.2];
    // AllayAi.throwItem: the liked player hears of the block below the deposit.
    let below = [
        target.x.floor() as i32,
        (target.y - 1.0).floor() as i32,
        target.z.floor() as i32,
    ];
    let uuid = allay_liked_uuid(level, key);
    // AllayAi.throwItem: one item of the pocket stack, its components and all.
    let stack = ItemStack { count: 1, ..item };
    level.trigger_block(uuid, "minecraft:allay_drop_item_on_block", below, &stack);
    if let Some(m) = level.parts().mobs.get_mut(key) {
        m.extra.allay.as_mut().unwrap().take(1);
        allay::set_pickup_cooldown(m, Some(60));
    }
    // ItemEntity.setDefaultPickUpDelay.
    level.spawn_item(stack, from, v, 10);
    // BehaviorUtils.throwItem: ItemEntity.setThrower(the allay).
    let allay = level.mob_uuid(id);
    if let Some(thrown) = level.just_spawned_item() {
        thrown.thrower = Some(allay);
    }
    let p = level.parts();
    if p.game_time % 7 == 0 && p.world.random.get_mut().next_double() < 0.9 {
        const PITCHES: [f32; 16] = [
            0.5625, 0.625, 0.75, 0.9375, 1.0, 1.0, 1.125, 1.25, 1.5, 1.875, 2.0, 2.25, 2.5, 3.0,
            3.75, 4.0,
        ];
        let pitch = PITCHES[p.world.random.get_mut().next_int_bound(16).unwrap_or(4) as usize];
        level.play_mob_bound_sound(
            key,
            "minecraft:entity.allay.item_thrown",
            6,
            1.0,
            pitch,
            false,
        );
    }
}
