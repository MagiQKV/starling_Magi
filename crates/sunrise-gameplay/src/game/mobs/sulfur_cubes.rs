//! Sulfur cubes on the game side (`SulfurCube.mobInteract`, `pickUpItem`,
//! `remove`): feeding babies, swallowing a held block, shearing it back
//! out, lighting an explosive one, swallowing blocks from the ground and
//! splitting into two babies.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::trading::mob_body;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::BlockPos;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::item_abilities::ability;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Species, Who, mob_synced_ref, sulfur_cube};
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// Spit the swallowed block out on top (`EntityAttachment.PASSENGER`).
    pub(in crate::game::server_side) fn eject_sulfur_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(pos) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let Some(item) = m.take_body_equipment() else {
            return;
        };
        let at = [pos.x, pos.y + f64::from(m.height()), pos.z];
        self.spawn_item(lp, item, at, [0.0, 0.2, 0.0], 10);
    }
    /// `SulfurCube.mobInteract`. Returns whether the click was used.
    pub fn interact_sulfur_cube(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
            return false;
        };
        if m.species() != Species::SulfurCube || !synced.alive() {
            return false;
        }
        let (id, at) = (base.id.get(), base.position());
        if m.is_baby() {
            // Slime balls grow a baby up by a tenth (`canAgeUp`: not while an age lock holds it).
            if !m.kind.food.iter().any(|f| f == item)
                || !sunrise_sim::mobs::ai::can_age_up(m, synced)
            {
                return false;
            }
            let secs = (-m.extra.age / 20) as f32 * 0.1;
            let mut base = *base;
            if let Some(mut work) = lend_mob_synced(&lp.common.lv.store, key)
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                // AgeableMob.ageUp: a grown cube is size 2 (SulfurCube.ageBoundaryReached).
                sunrise_sim::mobs::ai::age_up(m, &mut base, &mut work, secs as i32, false);
                self.settle_mob_row(lp, key, Some(&base), Some(&work));
            }
            self.consume_held(lp);
            self.sulfur_sound(lp, key, "entity.small_sulfur_cube.eat");
            return true;
        }
        if sulfur_cube::primed(m) {
            return false;
        }
        let explosive = sulfur_cube::archetype(m).is_some_and(|a| a.explosion.is_some());
        if explosive && matches!(item, "minecraft:flint_and_steel" | "minecraft:fire_charge") {
            if !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
            {
                let message = Text::translate("block.minecraft.tnt.disabled", &[]);
                self.server_send_overlay_message(lp, message);
                return false;
            }
            if let Some(mut base) = lp.common.lv.store.base(key).copied()
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
                && sulfur_cube::prime(m, &mut base, synced, false)
            {
                self.commit_base(lp, key, &base);
            }
            if item == "minecraft:flint_and_steel" {
                self.damage_held_tool(lp);
            } else {
                self.consume_held(lp);
            }
            self.award_stat(lp, "used", item, 1);
            return true;
        }
        if self.held_shears(lp, ability::SHEARS_REMOVE_ARMOR) && sulfur_cube::has_body(m) {
            // Shear: out comes the block, and nothing is swallowed for 5 s.
            let sheared = m.extra.body_stack().map(|s| s.item.clone());
            self.eject_sulfur_block(lp, key);
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.ints[3] = sulfur_cube::PICKUP_TIMER;
            }
            self.sulfur_sound(lp, key, "entity.sulfur_cube.eject");
            self.damage_held_tool(lp);
            // gameEvent(SHEAR, player).
            let ctx = self.who_context(lp, Some(Who::Player), None);
            self.post_game_event(lp, "minecraft:shear", [at.x, at.y, at.z], ctx);
            // CriteriaTriggers.PLAYER_SHEARED_EQUIPMENT with the body block.
            if let Some(body) = sheared
                && let Some((m, base)) = mob_body(lp, key)
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
            {
                let target = self.mob_entity(lp, m, base, synced);
                self.trigger_item_entity(
                    lp,
                    "minecraft:player_sheared_equipment",
                    &ItemStack::new(&body, 1),
                    &target,
                );
            }
            return true;
        }
        if sulfur_cube::swallowable(m, item) {
            // equipItem: not the same block again; the old one comes out.
            if m.extra.body_id() == Some(item) {
                return false;
            }
            self.eject_sulfur_block(lp, key);
            let held = lp.common.pl.inventory[lp.common.pl.selected]
                .clone()
                .map(|s| ItemStack { count: 1, ..s });
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.set_body_stack(held);
            }
            self.consume_held(lp);
            self.sulfur_sound(lp, key, "entity.sulfur_cube.absorb");
            // Entity.gameEvent(ENTITY_INTERACT): the cube is the source.
            let ctx = self.who_context(lp, Some(Who::Mob(id)), None);
            self.post_game_event(lp, "minecraft:entity_interact", [at.x, at.y, at.z], ctx);
            return true;
        }
        if item == "minecraft:bucket" {
            self.bucket_sulfur_cube(lp, key);
            return true;
        }
        false
    }

    /// `Bucketable.bucketMobPickup` for a sulfur cube, as the water bucket's mobs are picked up in `interact_mob`.
    pub(in crate::game::server_side) fn bucket_sulfur_cube(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let held = self.common.held(&lp.common).cloned();
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
            return;
        };
        let (at, id, components) = (
            m.center(base).components(),
            base.id.get(),
            sunrise_sim::entity_nbt::bucket_components(m, base, synced),
        );
        self.server_play_sound("minecraft:item.bucket.fill_sulfur_cube", at, 1.0, 1.0);
        // getBucketItemStack, then saveToBucketTag.
        let mut filled = ItemStack::new("minecraft:sulfur_cube_bucket", 1);
        filled.extra = Some(Box::new(components));
        self.trigger_item(lp, "minecraft:filled_bucket", &filled);
        // PlayerInteractTrigger: the bucket as it was, and the cube picked up.
        if let Some(stack) = &held
            && let Some((m, base)) = mob_body(lp, key)
            && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
        {
            let target = self.mob_entity(lp, m, base, synced);
            self.trigger_item_entity(
                lp,
                "minecraft:player_interacted_with_entity",
                stack,
                &target,
            );
        }
        // Leashable.dropLeash, then discard.
        self.break_leash(lp, id, true, false);
        self.remove_mob_now(lp, id, false);
        // ItemUtils.createFilledResult.
        self.filled_result(lp, filled);
        if let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            self.native_player_bucket_entity(lp, player, &name, id as i32, "minecraft:sulfur_cube");
        }
    }
    /// The resident sulfur cubes whose adopted body explodes, with its fuse: the cached `explosionData` `primeWhenOnPoweredPosition` may use this tick.
    pub fn sulfur_cubes_adopted_explosive(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<(u32, i32)> {
        let lv = &lp.common.lv;
        lv.bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == Species::SulfurCube)
            .filter_map(|(key, m)| {
                Some((
                    lv.store.base(key)?.id.get(),
                    sulfur_cube::adopted_explosion(m)?.0,
                ))
            })
            .collect()
    }
    /// `SulfurCube.primeWhenOnPoweredPosition`: an explosive cube in or next to redstone power lights the fuse `primable` names for it.
    pub fn sulfur_cube_power_priming(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        primable: &[(u32, i32)],
    ) {
        if primable.is_empty()
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
        {
            return;
        }
        let keys: Vec<EntityKey> = lp.common.lv.bodies.mobs.species_keys(Species::SulfurCube);
        for key in keys {
            let Some((m, base)) = mob_body(lp, key) else {
                continue;
            };
            let id = base.id.get();
            let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            if m.species() != Species::SulfurCube || !synced.alive() || sulfur_cube::primed(m) {
                continue;
            }
            let Some(&(_, fuse)) = primable.iter().find(|(primed, _)| *primed == id) else {
                continue;
            };
            let pos = base.position();
            let at = BlockPos::new(
                pos.x.floor() as i32,
                pos.y.floor() as i32,
                pos.z.floor() as i32,
            );
            let signal = self.with_level(lp, |b, level, ticks| {
                b.best_neighbor_signal(level, ticks, at)
            });
            if signal != 0
                && let Some(mut base) = lp.common.lv.store.base(key).copied()
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
                && sulfur_cube::prime_with_fuse(m, &mut base, synced, false, fuse)
            {
                self.commit_base(lp, key, &base);
            }
        }
    }
    /// `SulfurCubeSearchForItemsGoal` and `pickUpItem`: an adult with nothing inside hops to a block it can swallow within 8 and takes it in.
    pub fn sulfur_cube_pickups(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        let keys: Vec<EntityKey> = lp.common.lv.bodies.mobs.species_keys(Species::SulfurCube);
        for key in keys {
            let Some((m, base)) = mob_body(lp, key) else {
                continue;
            };
            let id = base.id.get();
            let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            if m.species() != Species::SulfurCube || !lp.lv.was_ticked(&lp.common.lv.bodies, key) {
                continue;
            }
            if !synced.alive() || m.is_baby() || sulfur_cube::has_body(m) || m.extra.ints[3] > 0 {
                set_point(lp, key, None);
                continue;
            }
            let reach = m.bounds(base).inflate(Vec3::new(8.0, 8.0, 8.0));
            let pos = base.position();
            // Mob.aiStep: items within the box grown by (1, 0, 1).
            let touch = m.bounds(base).inflate(Vec3::new(1.0, 0.0, 1.0));
            let lv = &lp.common.lv;
            let best = lv
                .bodies
                .items
                .iter()
                .filter_map(|(item_key, e)| {
                    let at = lv
                        .store
                        .base(item_key)
                        .filter(|b| !b.is_removed())?
                        .position();
                    (e.pickup_delay == 0
                        && reach.contains(at)
                        && sulfur_cube::swallowable(m, &e.stack.item))
                    .then(|| (item_key, at, at.distance_squared(pos)))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
            let Some((item_key, item_at, _)) = best else {
                set_point(lp, key, None);
                continue;
            };
            let Some(e) = lv.bodies.items.get(item_key) else {
                continue;
            };
            let close = touch.contains(item_at);
            let thrown_by_player = e
                .thrower
                .is_some_and(|uuid| Some(uuid) == self.common.level.player_uuid);
            let mut swallowed = e.stack.clone();
            swallowed.count = 1;
            let taken_item = e.clone();
            set_point(lp, key, Some([item_at.x, item_at.y, item_at.z]));
            if !griefing || !close {
                continue;
            }
            self.server_mob_take_item(lp, item_key, &taken_item, id);
            match lp.common.lv.bodies.items.get_mut(item_key).map(|e| {
                e.stack.count -= 1;
                e.stack.count
            }) {
                Some(0) => {
                    let _ = self.remove_dropped(lp, item_key);
                }
                Some(_) => self.sync_item_slots(lp, item_key, true),
                None => {}
            }
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.set_body_stack(Some(swallowed.clone()));
                m.extra.point = None;
            }
            self.sulfur_sound(lp, key, "entity.sulfur_cube.absorb");
            if thrown_by_player
                && let Some((m, base)) = mob_body(lp, key)
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
            {
                let target = self.mob_entity(lp, m, base, synced);
                self.trigger_item_entity(
                    lp,
                    "minecraft:thrown_item_picked_up_by_entity",
                    &swallowed,
                    &target,
                );
            }
        }
    }
}

fn set_point(
    lp: &mut crate::game::server_side::ServerTurn,
    key: EntityKey,
    point: Option<[f64; 3]>,
) {
    if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
        m.extra.point = point;
    }
}

impl ServerGame<'_> {
    pub(in crate::game::server_side) fn sulfur_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        sound: &str,
    ) {
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let at = m.center(base).components();
        self.server_play_sound(&format!("minecraft:{sound}"), at, 1.0, 1.0);
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::powder_snow::FilledResultGameExt as _;
