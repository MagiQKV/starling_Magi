//! Item entities and experience orbs a native mod adds to a level through a
//! `LevelRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles"): a block's
//! drop (`Block.popResource`), a plain item entity (`new ItemEntity` and
//! `addFreshEntity`) and experience (`ExperienceOrb.award`). They act where
//! the world is simulated, in the level in place: on the server thread, for a
//! server's players, and in-frame on the window's own level. Clients get the
//! new entities through the tracker, as any other.
use super::commands::entity_key_of;
use crate::game::ServerGame;
use crate::game::server_side::lan_entities::candidate_entity_id;
use mod_api::{EntityId, EntityRef, Incarnation, LevelRef};
pub use sunrise_gameplay_common::game::spill_common as spill;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_items::items::ItemStack;

impl ServerGame<'_> {
    /// Whether vanilla could make an item entity of `stack`: not empty
    /// (`ItemStack.isEmpty`) and of an item the registry has.
    pub(in crate::game::server_side) fn stack_spawns(&self, stack: &ItemStack) -> bool {
        stack.count > 0
            && &*stack.item != "minecraft:air"
            && self.common.res.items().get(&stack.item).is_some()
    }
    /// `spawn_item` of `stack` and the new item entity as a handle, unless a
    /// mod kept it out (`native_entity_join_level`). It is found by its id,
    /// since the hooks the spawn runs may add entities after it.
    fn spawn_level_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        stack: ItemStack,
        at: [f64; 3],
        motion: Option<[f64; 3]>,
        pickup_delay: i32,
    ) -> Option<EntityRef> {
        // `spawn_item` takes the next id.
        let id = candidate_entity_id(self.server.next_entity);
        self.add_item_entity(lp, stack, at, motion, pickup_delay);
        let key = entity_key_of(&lp.common.lv.store, id)?;
        lp.common.lv.bodies.items.contains(key).then(|| {
            EntityRef::new(
                level.epoch(),
                EntityId::new(id).expect("non-zero entity id"),
                Incarnation::ENTITY,
            )
        })
    }
    /// Drops `stack` as a broken block drops it (`Block.popResource`): an
    /// item entity at a random point within a quarter block of the middle of
    /// `pos` (three draws from the level random, made for an empty stack and
    /// with `block_drops` off too), with its own random motion and the
    /// default pickup delay of 10 ticks. None, with nothing spawned, for an
    /// empty stack or an unknown item, with the `block_drops` rule off, on a client,
    /// for a stale handle, once the entity ids run out (the level random is
    /// not drawn from), or an item a mod kept out (`native_entity_join_level`).
    pub fn level_pop_resource(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        stack: ItemStack,
    ) -> Option<EntityRef> {
        if self.entity_ids_exhausted() {
            return None;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            game.journal_level_random(lp);
            let at = spill::pop_position(lp.common.lv.world.random.get_mut(), pos);
            // Block.popResource's private overload checks these after the draws.
            if !game.stack_spawns(&stack)
                || !game
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
            {
                return Err(());
            }
            game.spawn_level_item(lp, level, stack, at, None, 10)
                .ok_or(())
        })
        .ok()
    }
    /// Spawns `stack` as an item entity at `x y z` (`new ItemEntity(level, x,
    /// y, z, stack)` and `addFreshEntity`): its own random motion (up 0.2, up
    /// to 0.1 either way across), with `pickup_delay` ticks before it can be
    /// picked up, as `ItemEntity.setPickupDelay` at construction (vanilla
    /// passes 10 for a block's drop, 40 for a player's throw and 32767 for
    /// never). None, with nothing
    /// spawned, for an empty stack or an unknown item, a value that isn't
    /// finite, on a client, for a stale handle, or an
    /// item a mod kept out (`native_entity_join_level`).
    pub fn level_spawn_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        pickup_delay: i32,
    ) -> Option<EntityRef> {
        self.spawn_item_at(lp, level, x, y, z, stack, None, pickup_delay)
    }
    /// `spawn_item` with the item entity's motion set to
    /// `motion` (blocks a tick), as `new ItemEntity(level, x, y, z, stack,
    /// deltaX, deltaY, deltaZ)`, and the same `pickup_delay` ticks before it
    /// can be picked up (`ItemEntity.setPickupDelay`). None in the same
    /// cases, and for a motion that isn't finite.
    pub fn level_spawn_item_with_motion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        motion: [f64; 3],
        pickup_delay: i32,
    ) -> Option<EntityRef> {
        self.spawn_item_at(lp, level, x, y, z, stack, Some(motion), pickup_delay)
    }
    fn spawn_item_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        motion: Option<[f64; 3]>,
        pickup_delay: i32,
    ) -> Option<EntityRef> {
        if self.entity_ids_exhausted() {
            return None;
        }
        let finite = [x, y, z]
            .into_iter()
            .chain(motion.into_iter().flatten())
            .all(f64::is_finite);
        if !finite || !self.stack_spawns(&stack) {
            return None;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            game.spawn_level_item(lp, level, stack, [x, y, z], motion, pickup_delay)
                .ok_or(())
        })
        .ok()
    }
    /// Awards `amount` experience at `x y z` as vanilla's `ExperienceOrb.award`
    /// does: orbs of the largest sizes first (2477, 1237, ... 3, 1), each
    /// drawing the id `tryMergeToExisting` compares from the level random and
    /// merging into an orb of the same value whose box meets the 1 block box
    /// around `x y z`, or else a new orb with its own random motion. The
    /// `block_drops` rule doesn't apply (vanilla's blocks check it before
    /// they award). True once the orbs are awarded, even if a mod keeps a new
    /// one out (`native_entity_join_level`). False, with no orbs, for 0, a
    /// value that isn't finite, on a client or for a stale handle.
    pub fn level_award_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        x: f64,
        y: f64,
        z: f64,
        amount: u32,
    ) -> bool {
        if amount == 0 || ![x, y, z].iter().all(|v| v.is_finite()) {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            game.spawn_orbs(lp, [x, y, z], amount);
            Ok(())
        })
        .is_ok()
    }
}
