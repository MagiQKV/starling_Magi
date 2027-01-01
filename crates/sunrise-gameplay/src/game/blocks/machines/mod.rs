//! Item-moving blocks: `HopperBlockEntity` (push, pull, item entities,
//! transfer cooldowns), `DispenserBlock` / `DropperBlock.dispenseFrom` with
//! the vanilla dispense behaviours Sunrise has entities for, and container
//! comparator signals (`AbstractContainerMenu.getRedstoneSignalFromContainer`).
pub(in crate::game) mod loot_access;
use crate::game::ServerGame;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::LevelEntities;
use sunrise_gameplay_common::game::machine_containers::{
    Containers, EntitySnapshot, Kind, PartSnapshot, PlacementAttempt, PlacementQuery,
    TakeThroughFace, View, bone_meal_stack,
};
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_gameplay_common::game::spill_common as spill;
#[cfg(test)]
mod can_take_item_through_face_tests;
pub mod cauldron_contents;
pub(in crate::game) mod crafter;
pub(in crate::game) mod native_energy;
pub(in crate::game) mod native_fluids;
pub(in crate::game) mod native_items;
use mod_api::{
    self, BlockSide, Capability, ENTITY_AUTOMATION, EntityId, EntityRef, ItemResource,
    ResourceHandler,
};
use std::{borrow::Cow, ops::ControlFlow};
use sunrise_core::{geometry::Direction, position::BlockPos, random::RandomSource};
use sunrise_game_data::Result;
use sunrise_items::items::ItemStack;
#[cfg(test)]
use sunrise_level::containers::ModContainer;
use sunrise_level::containers::{BlockEntity, HOPPER_SLOTS};
use sunrise_sim::save;
use sunrise_sim::store::{
    entity_store::{EntityStore, FamilyBody},
    key::EntityKey,
    occupant::ServerOccupant,
    query::QueryControl,
};
use sunrise_world::{level::LevelAccess, registry::BlockStateId};

#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay_common::hoppers::{
    HopperState, ItemColumns, cat_sitting_above, dir_from_name, items_reach_area, offset, room,
    shelf_signal,
};
#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay_common::hoppers::{Pos, hopper_cooldown_in};

/// What item automation reaches among the entities at its target (`ENTITY_AUTOMATION`).
pub(in crate::game) enum AutomationEntity {
    /// A container entity the game answers for, by id: reached as a vanilla container.
    Container(u32),
    /// An entity a mod's provider answers for, with its handler.
    Part(EntityRef, Capability<dyn ResourceHandler<ItemResource>>),
}

/// A block or entity destination, reached through its slots or a mod's handler.
pub(in crate::game) enum ContainerTarget<'a> {
    View(&'a View),
    Part(Capability<dyn ResourceHandler<ItemResource>>),
}

/// Wakes the sleeping hoppers whose suck area (`Hopper.SUCK_AABB`) `b` reaches.
pub(in crate::game::server_side) fn wake_hoppers_reaching(
    entities: &mut sunrise_level::block_entities::BlockEntities,
    b: sunrise_core::geometry::Aabb,
) {
    let (lo, hi) = (b.min_position(), b.max_position());
    for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
        for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
            for y in (lo.y.floor() as i32).saturating_sub(1)..=hi.y.floor() as i32 {
                entities.wake_hopper(&(x, y, z));
            }
        }
    }
}

/// The live entity `id` names in this level.
fn live_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// Whether `key` names a live item entity.
fn is_item(store: &EntityStore<ServerOccupant>, key: EntityKey) -> bool {
    matches!(store.body(key), Some(FamilyBody::Item(_)))
}

/// Whether `key` names a minecart or a boat.
fn is_vehicle(bodies: &LevelBodies, key: EntityKey) -> bool {
    bodies.carts.contains(key) || bodies.boats.contains(key)
}

impl ServerGame<'_> {
    pub fn hopper_cooldown(&self, lp: &crate::game::server_side::ServerTurn, pos: Pos) -> i32 {
        hopper_cooldown_in(&lp.lv.hoppers, &lp.common.lv.world, pos)
    }
}

#[derive(Clone, Copy)]
pub(in crate::game) enum Insertion {
    Automation(Option<Pos>),
    /// The pull transaction keeps just the receiving hopper's slot.
    Pull,
    /// A capability write may need to keep the whole entity.
    Capability,
}

#[derive(PartialEq, Eq)]
pub(in crate::game) enum MoveIn {
    /// The offer was refused or had no room; a pull can try the next slot.
    Skipped,
    /// A fitting slot failed to take the stack; a pull must abort.
    Blocked,
    Moved,
}

/// The API snapshots for one take transfer (a hopper's pull, one extract): the source
/// entity, read again when a write changes its revision, and its block state, converted
/// again only when the state changes. Each asked slot's own stack is converted per ask.
#[derive(Default)]
pub struct TakeAttempt {
    entity: Option<EntitySnapshot>,
    /// The engine state last converted, and its API form (None when it can't be represented).
    state: Option<(BlockStateId, Option<mod_api::BlockState>)>,
}

/// A take query that may ask a mod container's part: the game hosting the query, and the
/// snapshots of the transfer it belongs to.
pub struct TakeAsk<'q, 'g> {
    pub game: &'q ServerGame<'g>,
    pub attempt: &'q mut TakeAttempt,
    pub lp: &'q crate::game::server_side::ServerTurn,
}

impl TakeAttempt {
    /// A mod container's `can_take_item_through_face` answer for `slot` of `entity` at
    /// `pos`, when its type listens: `None` keeps the declared output slots, and an entity,
    /// state or stack the API cannot represent refuses the take.
    fn ask(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        game: &ServerGame<'_>,
        pos: Pos,
        entity: &sunrise_level::containers::ModBlockEntity,
        slot: usize,
        stack: &ItemStack,
        face: Direction,
    ) -> Option<bool> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;

        let snapshot = match EntitySnapshot::current(
            &mut self.entity,
            mod_api::HookId::CanTakeItemThroughFace,
            pos,
            entity,
        ) {
            PartSnapshot::Unsubscribed => return None,
            PartSnapshot::Unrepresentable => return Some(false),
            PartSnapshot::Ready(snapshot) => snapshot,
        };
        let (x, y, z) = pos;
        let unreadable = |what: &dyn std::fmt::Debug| {
            log::debug!("Sunrise: can_take_item_through_face could not read {what:?} at {pos:?}");
        };
        let block = lp.common.lv.world.block(x, y, z);
        let state = match self.state {
            Some((seen, state)) if seen == block => state,
            _ => {
                let state = block.try_into_api().inspect_err(|e| unreadable(e)).ok();
                self.state = Some((block, state));
                state
            }
        };
        let Some(state) = state else {
            return Some(false);
        };
        let Ok(offered) = stack.try_into_api().inspect_err(|e| unreadable(e)) else {
            return Some(false);
        };
        let mut allowed = None;
        game.native_can_take_item_through_face(
            lp,
            snapshot,
            mod_api::BlockPos::new(x, y, z),
            state,
            slot,
            &offered,
            face,
            &mut allowed,
        );
        allowed
    }
}

impl TakeThroughFace for TakeAsk<'_, '_> {
    fn ask_take(
        self,
        pos: Pos,
        entity: &sunrise_level::containers::ModBlockEntity,
        slot: usize,
        stack: &ItemStack,
        face: Direction,
    ) -> Option<bool> {
        self.attempt
            .ask(self.lp, self.game, pos, entity, slot, stack, face)
    }
}

#[cfg(test)]
pub(in crate::game::server_side) trait ViewTestSlots {
    fn slots_to_add(&self, face: Option<Direction>) -> Vec<usize>;
}

#[cfg(test)]
impl ViewTestSlots for View {
    fn slots_to_add(&self, face: Option<Direction>) -> Vec<usize> {
        self.slots_to_add_iter(face).collect()
    }
}

impl ServerGame<'_> {
    pub fn containers<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> Containers<'a> {
        Containers {
            world: &lp.common.lv.world,
            behaviours: self.common.res.behaviours(),
            items: self.items(),
            registry: self.common.pack.assets.registry,
            brewing: Some(&self.stations().brewing),
            store: LevelEntities::Server(&lp.common.lv.store),
            bodies: &lp.common.lv.bodies,
        }
    }
    pub(in crate::game) fn stored_container_signal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> i32 {
        // Match a GameLevel view; the level's block entities own the slots.
        Containers {
            brewing: None,
            ..self.containers(lp)
        }
        .stored_container_signal(pos)
    }
    pub(in crate::game::server_side) fn block_can_place(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        slot: usize,
        stack: &ItemStack,
    ) -> bool {
        let containers = self.containers(lp);
        let Some(view) = containers.view((pos[0], pos[1], pos[2]), false) else {
            return false;
        };
        view.kind == Kind::Shulker
            || containers.can_place(
                &view,
                slot,
                stack,
                PlacementQuery::Offer(&mut PlacementAttempt::default()),
            )
    }
    pub fn slot_mut_at<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        view: &View,
        slot: usize,
    ) -> Option<&'a mut Option<ItemStack>> {
        let (pos, i) = view.locate(slot)?;
        let entity = lp.common.lv.world.block_entities.get_mut(&pos)?;
        entity.slot_mut(i)
    }
    /// `BlockEntity.setChanged` for every block entity of a container.
    pub fn view_changed(&mut self, lp: &mut crate::game::server_side::ServerTurn, view: &View) {
        // A composter's containers change its block state instead.
        if let Kind::Composter(_) = view.kind {
            return;
        }
        for (pos, _) in view.parts() {
            self.container_changed(lp, pos);
            // `ShelfBlockEntity.setChanged()` (the no-argument override posts
            // `BLOCK_ACTIVATE`): a container writing a shelf's slot is heard.
            if matches!(
                lp.common.lv.world.block_entities.get(&pos),
                Some(BlockEntity::Shelf(_))
            ) {
                let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
                self.post_block_game_event(
                    lp,
                    "minecraft:block_activate",
                    [pos.0, pos.1, pos.2],
                    None,
                    Some(state),
                );
            }
        }
    }
    /// `BlockEntity.setChanged` at `pos`: comparators re-read the container.
    pub fn container_changed(&mut self, lp: &mut crate::game::server_side::ServerTurn, pos: Pos) {
        if pos.1 == super::minecarts::CART_KEY_Y {
            return;
        }
        if mod_api::__private::has_scoped_hook(mod_api::HookId::ContentsChanged)
            && let Some(level) = self.native_level_here(lp)
        {
            let at = BlockPos::new(pos.0, pos.1, pos.2);
            self.native_contents_changed(
                lp,
                level,
                at,
                lp.common.lv.world.block(pos.0, pos.1, pos.2),
                None,
            );
        }
        self.container_changed_without_hook(lp, pos);
    }

    #[allow(dead_code)]
    pub(in crate::game) fn server_container_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        self.container_changed(lp, pos);
    }

    /// `BlockEntity.setChanged` updates without dispatching `contents_changed` again.
    pub(in crate::game) fn container_changed_without_hook(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        if pos.1 == super::minecarts::CART_KEY_Y {
            return;
        }
        self.chiseled_bookshelf_synced(lp, pos);
        if matches!(
            lp.common.lv.world.block_entities.get(&pos),
            Some(BlockEntity::Shelf(_))
        ) {
            self.mark_block_entity_updated(lp, pos);
        }
        // A double chest's other half changes with it.
        let other = self.common.chest_other_half(&lp.common, pos);
        for pos in std::iter::once(pos).chain(other) {
            // A hopper under this container reads it: a change here is one for it.
            lp.common.lv.world.block_entities.wake_below(&pos);
            lp.common.lv.world.modified.insert((pos.0 >> 4, pos.2 >> 4));
            self.with_level(lp, |b, level, ticks| {
                b.container_changed(level, ticks, BlockPos::new(pos.0, pos.1, pos.2))
            });
        }
        // A write outside any transaction (a hopper, `/item replace`): committed writes are
        // reported once at their root commit instead.
        if self.transaction_lifecycle() == mod_api::TransactionLifecycle::None {
            self.notify_block_menu_slot_changed(lp, pos, |_, _| None);
        }
    }
    /// `HopperBlockEntity.tryMoveInItem`.
    pub(in crate::game::server_side) fn try_move_in_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        insertion: Insertion,
        view: &View,
        stack: ItemStack,
        slot: usize,
        attempt: &mut PlacementAttempt,
    ) -> (Option<ItemStack>, MoveIn) {
        let (rest, result) = self.move_in_item(lp, insertion, view, stack, slot, attempt);
        if result == MoveIn::Moved {
            self.view_changed(lp, view);
            // JukeboxBlockEntity.setTheItem through a hopper's or a dropper's
            // transfer: the disc it lands on starts playing.
            if view.kind == Kind::Jukebox {
                let (x, y, z) = view.first.0;
                self.jukebox_inserted(lp, [x, y, z]);
            }
        }
        (rest, result)
    }
    /// `tryMoveInItem` before `setChanged`: ask about the full offer, then keep and
    /// write the admitted slot. A skipped slot is never journaled.
    pub(in crate::game::server_side) fn move_in_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        insertion: Insertion,
        view: &View,
        mut stack: ItemStack,
        slot: usize,
        attempt: &mut PlacementAttempt,
    ) -> (Option<ItemStack>, MoveIn) {
        let c = self.containers(lp);
        if !c.can_place(view, slot, &stack, PlacementQuery::Offer(attempt)) {
            return (Some(stack), MoveIn::Skipped);
        }
        // Capability operations use the same saved slot as hoppers, but may first
        // access a pot that still has loot. Discovery never reaches this write path.
        if view.kind == Kind::Pot && matches!(insertion, Insertion::Capability) {
            let pos = view.first.0;
            let at = [pos.0, pos.1, pos.2];
            if spill::saved_entity(&lp.common.lv.world, at)
                .is_some_and(|tag| tag.get("LootTable").is_some())
            {
                self.journal_saved_pot(lp, pos);
                self.journal_block_loot_random(lp);
                if let Some(tag) = self.pot_tag(lp, at) {
                    spill::put_saved_entity(&mut lp.common.lv.world, at, tag);
                    self.after_commit(
                        lp,
                        sunrise_gameplay_common::game::transactions::After::Changed(pos),
                    );
                }
            }
        }
        let c = self.containers(lp);
        let (from_hopper, count) = match insertion {
            Insertion::Automation(from_hopper) => (from_hopper, stack.count),
            Insertion::Pull | Insertion::Capability => {
                let count = c.insertion_room(view, slot, &stack).min(stack.count);
                if count == 0 {
                    return (Some(stack), MoveIn::Skipped);
                }
                if matches!(insertion, Insertion::Pull) {
                    let Some((pos, index)) = view.locate(slot) else {
                        return (Some(stack), MoveIn::Blocked);
                    };
                    self.journal_block_entity_slot(lp, pos, index);
                } else {
                    self.journal_view_slot(lp, view, slot);
                }
                (None, count)
            }
        };
        self.unpack_inventory_slot(lp, view, slot);
        let was_empty = self.inventory_is_empty(lp, view);
        let c = self.containers(lp);
        let vanilla_max = c.max_stack(&stack);
        let override_limit = view
            .locate(slot)
            .and_then(|(pos, _)| c.world.container_stack_limit(pos));
        let restricted = override_limit.is_some_and(|limit| limit < vanilla_max);
        let max = override_limit.map_or(vanilla_max, |limit| vanilla_max.min(limit));
        if restricted && max == 0 {
            return (Some(stack), MoveIn::Blocked);
        }

        let mut success = false;
        let mut filled_empty = false;
        let mut pot = if view.kind == Kind::Pot {
            let pos = view.first.0;
            let Some(tag) = spill::saved_entity(&lp.common.lv.world, [pos.0, pos.1, pos.2])
                .or_else(|| self.common.pot_data(&lp.common, [pos.0, pos.1, pos.2]))
            else {
                return (Some(stack), MoveIn::Blocked);
            };
            let item = tag.get("item").and_then(save::item_from_nbt);
            Some((tag, item))
        } else {
            None
        };
        let target = if let Some((_, item)) = &mut pot {
            item
        } else {
            let Some(target) = self.slot_mut_at(lp, view, slot) else {
                return (Some(stack), MoveIn::Blocked);
            };
            target
        };
        let beyond_slot = stack.count - count;
        stack.count = count;
        // An empty stack a mod left in its slot: the slot is free (`isEmpty`).
        if target.as_ref().is_some_and(|s| s.count == 0) {
            *target = None;
        }
        match target {
            None => {
                // HopperBlockEntity.setItem limits the accepted stack, then
                // tryMoveInItem consumes the input even when it exceeded that limit.
                *target = Some(ItemStack {
                    count: stack.count.min(max),
                    ..stack.clone()
                });
                stack.count = if restricted { stack.count.saturating_sub(max) } else { 0 };
                success = true;
                filled_empty = true;
            }
            Some(current)
                // HopperBlockEntity.canMergeItems
                if current.count <= max && current.same_item_same_components(&stack) =>
            {
                let space = max.saturating_sub(current.count);
                let count = stack.count.min(space);
                stack.count -= count;
                current.count += count;
                success = count > 0;
            }
            Some(_) => {}
        }
        if success && let Some((mut tag, item)) = pot {
            let pos = view.first.0;
            Self::set_pot_slot(self.common.res.items(), &mut tag, item);
            spill::put_saved_entity(&mut lp.common.lv.world, [pos.0, pos.1, pos.2], tag);
            if !matches!(insertion, Insertion::Capability) {
                self.mark_block_entity_updated(lp, pos);
            }
        }
        // tryMoveInItem's setItem on an empty slot: AbstractFurnaceBlockEntity.setItem restarts
        // the cooking for a new input (a merge only grows the stack, and keeps it).
        let recipes = server_world_recipes!(self);
        if filled_empty
            && let Some((pos, 0)) = view.locate(slot)
            && let Some(BlockEntity::Furnace(furnace)) =
                lp.common.lv.world.block_entities.get_mut(&pos)
        {
            use sunrise_sim::furnace::FurnaceCooking;
            let input = furnace.items[0].take();
            furnace.set_input(&self.common.loop_context, recipes, input);
        }
        if success && was_empty && view.kind == Kind::Hopper {
            let dest = view.first.0;
            let from_ticked = from_hopper.and_then(|p| lp.lv.hoppers.get(&p).map(|h| h.ticked));
            let state = lp.lv.hoppers.entry(dest).or_default();
            if state.cooldown <= 8 {
                let skip = i32::from(from_ticked.is_some_and(|t| state.ticked >= t));
                state.cooldown = 8 - skip;
            }
        }
        let result = if success {
            attempt.wrote_entity();
            MoveIn::Moved
        } else {
            MoveIn::Blocked
        };
        stack.count += beyond_slot;
        ((stack.count > 0).then_some(stack), result)
    }
    /// `HopperBlockEntity.addItem(from, container, stack, direction)`; the remainder.
    pub fn add_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from_hopper: Option<Pos>,
        view: &View,
        stack: ItemStack,
        face: Option<Direction>,
    ) -> Option<ItemStack> {
        if let Kind::Composter(_) = view.kind {
            let (x, y, z) = view.first.0;
            return self.composter_container_insert(
                lp,
                [x, y, z],
                stack,
                face == Some(Direction::Up),
            );
        }
        let mut attempt = PlacementAttempt::default();
        let mut rest = Some(stack);
        for slot in view.slots_to_add_iter(face) {
            let Some(stack) = rest.take() else { break };
            rest = self
                .try_move_in_item(
                    lp,
                    Insertion::Automation(from_hopper),
                    view,
                    stack,
                    slot,
                    &mut attempt,
                )
                .0;
        }
        rest
    }
    /// Remove one item from a slot (`removeItem(slot, 1)`).
    pub(in crate::game::server_side) fn take_one(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        view: &View,
        slot: usize,
    ) -> Option<ItemStack> {
        if view.kind == Kind::Pot {
            return self.pot_take_one(lp, view.first.0);
        }
        self.containers(lp).get(view, slot)?;
        let target = self.slot_mut_at(lp, view, slot)?;
        let current = target.as_mut()?;
        let one = current.split_off(1);
        if current.count == 0 {
            *target = None;
        }
        Some(one)
    }
    /// `ContainerSingleItem.removeItem(0, 1)` on a decorated pot's saved slot.
    pub(in crate::game::server_side) fn pot_take_one(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<ItemStack> {
        let mut tag = spill::saved_entity(&lp.common.lv.world, [pos.0, pos.1, pos.2])?;
        let mut item = tag.get("item").and_then(save::item_from_nbt)?;
        if item.count == 0 {
            return None;
        }
        let one = item.split_off(1);
        self.pot_store(lp, pos, &mut tag, (item.count > 0).then_some(item));
        Some(one)
    }
    /// Undo `pot_take_one` after a failed move.
    pub(in crate::game::server_side) fn pot_put_back(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        one: ItemStack,
    ) {
        let Some(mut tag) = spill::saved_entity(&lp.common.lv.world, [pos.0, pos.1, pos.2]) else {
            return;
        };
        let item = match tag.get("item").and_then(save::item_from_nbt) {
            Some(mut current) => {
                current.count += one.count;
                current
            }
            None => one,
        };
        self.pot_store(lp, pos, &mut tag, Some(item));
    }
    /// Write a pot's saved item slot, keeping the tag's other metadata.
    pub(in crate::game::server_side) fn pot_store(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        tag: &mut Tag,
        item: Option<ItemStack>,
    ) {
        Self::set_pot_slot(self.common.res.items(), tag, item);
        spill::put_saved_entity(&mut lp.common.lv.world, [pos.0, pos.1, pos.2], tag.clone());
        self.mark_block_entity_updated(lp, pos);
    }
    pub(in crate::game::server_side) fn set_pot_slot(
        items: &sunrise_items::items::Items,
        tag: &mut Tag,
        item: Option<ItemStack>,
    ) {
        if let Tag::Compound(map) = tag {
            match item {
                Some(item) => {
                    map.insert("item".into(), save::item_to_nbt(&item, items));
                }
                None => {
                    map.remove(&"item".into());
                }
            }
        }
    }
    /// Undo `take_one` after a failed move.
    pub(in crate::game::server_side) fn put_back(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        view: &View,
        slot: usize,
        one: ItemStack,
    ) {
        if view.kind == Kind::Pot {
            self.pot_put_back(lp, view.first.0, one);
            return;
        }
        if let Some(target) = self.slot_mut_at(lp, view, slot) {
            match target {
                Some(current) => current.count += one.count,
                None => *target = Some(one),
            }
        }
    }
    /// `HopperBlockEntity.pushItemsTick` of the hopper at `pos`, if its block
    /// is still a hopper (`BlockEntityType.isValid`).
    pub fn tick_hopper(&mut self, lp: &mut crate::game::server_side::ServerTurn, pos: Pos) {
        let time = self.level_data.game_time;
        // Every hopper keeps its cooldown and the tick it last ticked
        // (`HopperBlockEntity.tickedGameTime`), idle ones too: a hopper that
        // receives an item reads it for its cooldown (8, or 7 once it ticked).
        let state = lp.lv.hoppers.entry(pos).or_default();
        state.cooldown = state.cooldown.wrapping_sub(1);
        state.ticked = time;
        if state.cooldown > 0 {
            return;
        }
        state.cooldown = 0;
        // Most ticks only advance the cooldown: the block is checked when the
        // hopper is about to move, not on every tick it waits.
        let hopper = sunrise_game_data::block_entity_types::factory_block(
            &self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(pos.0, pos.1, pos.2))
                .name,
        ) == "minecraft:hopper";
        if !hopper {
            lp.lv.hoppers.remove(&pos);
            return;
        }
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        // A hopper a redstone signal turned off has nothing to try until the
        // signal changes, which wakes it through `state_changed`.
        if self.containers(lp).prop(state, "enabled") == Some("false") {
            lp.common.lv.world.block_entities.sleep_hopper(pos);
            return;
        }
        let moved = self.hopper_try_move_items_with_state(lp, pos, state);
        // An empty hopper with no source above has nothing to take or push:
        // its inventory, the block above and the items or vehicles reaching
        // it are what wake it.
        if !moved && self.hopper_has_no_source(lp, pos) {
            lp.common.lv.world.block_entities.sleep_hopper(pos);
        }
    }
    /// Keeps a sleeping hopper's transfer state current without its transfer
    /// attempt: vanilla decrements the cooldown and stamps `tickedGameTime` on
    /// every tick, and a feeder that runs later in the same tick reads the
    /// stamp to choose 7 ticks over 8.
    pub(in crate::game) fn tick_sleeping_hopper(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let state = lp.lv.hoppers.entry(pos).or_default();
        state.cooldown = state.cooldown.wrapping_sub(1).max(0);
        state.ticked = self.level_data.game_time;
    }
    /// Drops the cooldowns of hoppers whose block entity is gone.
    pub(in crate::game) fn forget_gone_hoppers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let entities = &lp.common.lv.world.block_entities;
        lp.lv.hoppers.retain(|p, _| {
            matches!(entities.get(p), Some(BlockEntity::Chest(items)) if items.len() == HOPPER_SLOTS)
        });
    }
    /// `HopperBlockEntity.tryMoveItems` with `suckInItems`.
    pub fn hopper_try_move_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        self.hopper_try_move_items_with_state(lp, pos, state);
    }
    /// Whether the hopper moved an item this tick.
    pub(in crate::game::server_side) fn hopper_try_move_items_with_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        state: BlockStateId,
    ) -> bool {
        let c = self.containers(lp);
        let enabled = c.prop(state, "enabled") != Some("false");
        let Some(view) = c.view(pos, false) else {
            return false;
        };
        if lp.lv.hoppers.get(&pos).is_some_and(|h| h.cooldown > 0) || !enabled {
            return false;
        }
        self.native_prepare_hopper_transfer(lp, [pos.0, pos.1, pos.2]);
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(pos),
            None,
        );
        let c = self.containers(lp);
        let mut changed = false;
        if !c.is_empty(&view) {
            changed = self.hopper_eject(lp, pos, &view);
        }
        if !self.hopper_is_stacked(lp, &view) {
            changed |= self.hopper_suck(lp, pos, &view);
        }
        if changed {
            lp.lv.hoppers.entry(pos).or_default().cooldown = 8;
            self.container_changed(lp, pos);
        }
        changed
    }
    /// Whether an empty hopper has no source to take from: no container above
    /// it (block, container entity or mod container) and nothing in its slots.
    /// Dropped items and container vehicles are left to the wake scans, which
    /// run before the hoppers tick.
    pub(in crate::game::server_side) fn hopper_has_no_source(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        // A mod's transfer listener and a mod entity's item handler keep their
        // every-eligible-tick contract: an idle hopper that would call them
        // stays awake.
        if mod_api::__private::listened(mod_api::HookId::PrepareHopperTransfer)
            || mod_api::has_entity_providers(&ENTITY_AUTOMATION)
        {
            return false;
        }
        let empty = matches!(
            lp.common.lv.world.block_entities.get(&pos),
            Some(BlockEntity::Chest(items)) if items.iter().all(Option::is_none)
        );
        if !empty {
            return false;
        }
        let above = (pos.0, pos.1 + 1, pos.2);
        if self.containers(lp).hopper_insertion_view(above).is_some()
            || matches!(
                lp.common.lv.world.block_entities.get(&above),
                Some(BlockEntity::Mod(_))
            )
        {
            return false;
        }
        // A mod block without a container block entity can still answer with an
        // item handler: only its own provider table says, so a provider that
        // later offers an item is never slept over.
        let Some(level) = self.native_level_here(lp) else {
            return false;
        };
        let provider_at = |pos: Pos| mod_api::BlockSide {
            level,
            pos: [pos.0, pos.1, pos.2],
            side: Some(Direction::Down),
        };
        if mod_api::block_providers(
            &mod_api::ITEMS,
            &crate::game::server_side::ServerAt {
                g: &mut *self,
                lp: &mut *lp,
            },
            provider_at(above),
        )
        .is_some()
            || mod_api::block_providers(
                &mod_api::ITEMS,
                &crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                provider_at(pos),
            )
            .is_some()
        {
            return false;
        }
        let at = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 1.5,
            f64::from(pos.2) + 0.5,
        ];
        self.container_entities_at(lp, at).is_empty()
    }
    /// Wakes the sleeping hoppers whose suck area a dropped item's box reaches, before the hoppers tick.
    pub(in crate::game) fn wake_hoppers_near_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !lp.common.lv.world.block_entities.any_hopper_asleep() {
            return;
        }
        let store = &lp.common.lv.store;
        let entities = &mut lp.common.lv.world.block_entities;
        for key in store.iter_live_keys().filter(|&key| is_item(store, key)) {
            if let Some(bounds) = store.bounds(key) {
                wake_hoppers_reaching(entities, bounds);
            }
        }
    }
    /// Wakes the sleeping hoppers an item dropped mid-pass reaches, which the pass's scan came before.
    pub(in crate::game::server_side) fn wake_hoppers_near_dropped_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        if !lp.common.lv.world.block_entities.any_hopper_asleep() {
            return;
        }
        let Some(bounds) = live_key(lp, id)
            .filter(|&key| is_item(&lp.common.lv.store, key))
            .and_then(|key| lp.common.lv.store.bounds(key))
        else {
            return;
        };
        wake_hoppers_reaching(&mut lp.common.lv.world.block_entities, bounds);
    }
    /// Wakes the sleeping hoppers a minecart or boat could be taken from.
    pub(in crate::game) fn wake_hoppers_near_vehicles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !lp.common.lv.world.block_entities.any_hopper_asleep() {
            return;
        }
        let (store, bodies) = (&lp.common.lv.store, &lp.common.lv.bodies);
        let entities = &mut lp.common.lv.world.block_entities;
        for key in store
            .iter_live_keys()
            .filter(|&key| is_vehicle(bodies, key))
        {
            if let Some(bounds) = store.bounds(key) {
                wake_hoppers_reaching(entities, bounds);
            }
        }
    }
    /// `HopperBlockEntity.entityInside` for the item entities that moved this
    /// tick: an item whose box meets the hopper's bowl (`Hopper.INSIDE`) and
    /// its suck area runs `tryMoveItems` with that item as the pickup, in the
    /// entity phase, before the hopper's own tick counts its cooldown down.
    pub(in crate::game::server_side) fn hoppers_catch_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !lp.common.lv.world.block_entities.has_container_candidates() {
            return;
        }
        let items: Vec<EntityKey> = lp
            .common
            .lv
            .store
            .iter_live_keys()
            .filter(|&key| is_item(&lp.common.lv.store, key))
            .collect();
        for entity in items {
            let (store, bodies) = (&lp.common.lv.store, &lp.common.lv.bodies);
            let (Some(item), Some(base), Some(b)) = (
                bodies.items.get(entity),
                store.base(entity).filter(|base| !base.is_removed()),
                store.bounds(entity),
            ) else {
                continue;
            };
            // `ItemEntity.tick` moves 1 of 4 ticks at rest, and `checkInsideBlocks` follows a move.
            let moved = base.position() != item.previous
                || base
                    .tick_count
                    .wrapping_add(base.id.get())
                    .is_multiple_of(4);
            if !moved || item.stack.count == 0 {
                continue;
            }
            let (lo, hi) = (b.min_position(), b.max_position());
            let mut found = None;
            'blocks: for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
                for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                    for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                        let state = lp.common.lv.world.block(x, y, z);
                        if sunrise_game_data::block_entity_types::factory_block(
                            &self.common.res.facts().get(state).name,
                        ) != "minecraft:hopper"
                        {
                            continue;
                        }
                        // Hopper.INSIDE: the bowl, 2..14 wide and from 11/16 up.
                        let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
                        if lo.x < fx + 0.875
                            && hi.x > fx + 0.125
                            && lo.y < fy + 1.0
                            && hi.y > fy + 11.0 / 16.0
                            && lo.z < fz + 0.875
                            && hi.z > fz + 0.125
                        {
                            found = Some((x, y, z));
                            break 'blocks;
                        }
                    }
                }
            }
            let Some(pos) = found else {
                continue;
            };
            self.hopper_take_item(lp, pos, entity);
        }
    }
    /// `tryMoveItems(…, () -> addItem(hopper, itemEntity))`; true when the item entity was taken whole.
    pub(in crate::game::server_side) fn hopper_take_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        entity: EntityKey,
    ) -> bool {
        if lp.lv.hoppers.get(&pos).is_some_and(|h| h.cooldown > 0) {
            return false;
        }
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        let c = self.containers(lp);
        if c.prop(state, "enabled") == Some("false") {
            return false;
        }
        let Some(view) = c.view(pos, false) else {
            return false;
        };
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(pos),
            None,
        );
        let c = self.containers(lp);
        let mut changed = false;
        if !c.is_empty(&view) {
            changed = self.hopper_eject(lp, pos, &view);
        }
        let mut taken = false;
        if !self.hopper_is_stacked(lp, &view)
            && let Some(stack) = lp
                .common
                .lv
                .bodies
                .items
                .get(entity)
                .map(|e| e.stack.clone())
        {
            let allowed = self.with_level(lp, |_, level, _| {
                level.allow_hopper_pickup_item(
                    BlockPos::new(pos.0, pos.1, pos.2),
                    &stack.item,
                    stack.count,
                )
            });
            match allowed
                .then(|| self.add_item(lp, None, &view, stack, None))
                .flatten()
            {
                None if !allowed => {}
                None => {
                    self.remove_item_entity(lp, entity);
                    taken = true;
                    changed = true;
                }
                Some(rest) => {
                    if let Some(item) = lp.common.lv.bodies.items.get_mut(entity) {
                        item.stack = rest;
                    }
                    self.sync_item_slots(lp, entity, true);
                }
            }
        }
        if changed {
            lp.lv.hoppers.entry(pos).or_default().cooldown = 8;
            self.container_changed(lp, pos);
        }
        taken
    }
    /// A mod's item handler through `side`. Vanilla containers and container providers keep
    /// their direct automation path even when a capability overrides their public storage.
    pub(in crate::game::server_side) fn item_part_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        side: Direction,
    ) -> Option<Capability<dyn ResourceHandler<ItemResource>>> {
        let at = BlockSide {
            level: self.native_level_here(lp)?,
            pos: [pos.0, pos.1, pos.2],
            side: Some(side),
        };
        let providers = mod_api::block_providers(
            &mod_api::ITEMS,
            &crate::game::server_side::ServerAt {
                g: &mut *self,
                lp: &mut *lp,
            },
            at,
        )?;
        if self.vanilla_automation_container(lp, pos) {
            return None;
        }
        let game = self.container_size(lp, at).is_some();
        providers.ask(
            &mut crate::game::server_side::ServerAt {
                g: &mut *self,
                lp: &mut *lp,
            },
            game,
        )
    }
    /// Offers `stack` to a capability part and, in the same transaction, `take`s what it took
    /// from where it came, after the part's own writes, so a part handing it on back into the
    /// source loses nothing: how many went. A part taking none, a part answering more than it
    /// was offered (a mod bug) and a failed `take` undo the move (none went).
    pub(in crate::game::server_side) fn put_into_part(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        stack: &ItemStack,
        take: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, u32) -> Option<()>,
    ) -> u32 {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        let Ok(snapshot) = stack.try_into_api() else {
            return 0;
        };
        let resource = ItemResource::of(&snapshot);
        self.storage_transaction(lp, |game, lp, tx| {
            let host: &mut dyn mod_api::ServerHost = &mut crate::game::server_side::ServerAt {
                g: &mut *game,
                lp: &mut *lp,
            };
            let went = part
                .insert(host, tx, &resource, stack.count)
                .map_err(|_| ())?;
            if went == 0 {
                return Err(());
            }
            take(game, lp, went).map(|()| went).ok_or(())
        })
        .unwrap_or(0)
    }
    /// `InventoryMoveItemEvent` for `item` going from `source` to `destination`, where one end
    /// is a capability part: whether a mod canceled the move.
    pub(in crate::game::server_side) fn part_move_canceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: [i32; 3],
        destination: [i32; 3],
        item: &str,
    ) -> bool {
        let mut cancel = false;
        self.native_inventory_move_item(lp, source, destination, item, &mut cancel);
        cancel
    }
    /// Whether the container a dropper faces is full on `side`, by the checks a hopper makes before it asks about a move.
    fn container_target_is_full(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        into: &ContainerTarget<'_>,
        side: Direction,
    ) -> bool {
        match into {
            ContainerTarget::View(view) => self.inventory_is_full(lp, view, side),
            ContainerTarget::Part(part) => mod_api::resource_util::is_full(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                part,
            ),
        }
    }
    /// `InventoryMoveItemEvent` for the item a dropper at `source` is about to move into the container at `destination`: whether a mod canceled the move.
    pub(in crate::game::server_side) fn dropper_move_canceled(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        source: (i32, i32, i32),
        destination: (i32, i32, i32),
        item: &str,
    ) -> bool {
        let mut cancel = false;
        self.native_inventory_move_item(
            lp,
            [source.0, source.1, source.2],
            [destination.0, destination.1, destination.2],
            item,
            &mut cancel,
        );
        cancel
    }
    /// `HopperBlockEntity.ejectItems`: one root attempt across source slots, restoring each
    /// refused slot directly. Only the caller's final cooldown mark changes the hopper.
    pub(in crate::game::server_side) fn eject_into_part(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hopper: &View,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        at: [i32; 3],
    ) -> bool {
        if mod_api::resource_util::is_full(
            &mut crate::game::server_side::ServerAt {
                g: &mut *self,
                lp: &mut *lp,
            },
            part,
        ) {
            return false;
        }
        let from = self.container_world_pos(lp, hopper);
        self.storage_transaction(lp, |game, lp, tx| {
            use sunrise_gameplay_common::game::api_values::TryIntoApi;
            for slot in 0..hopper.len() {
                let Some(snapshot) = game
                    .containers(lp)
                    .get(hopper, slot)
                    .and_then(|stack| stack.try_into_api().ok())
                else {
                    continue;
                };
                let resource = ItemResource::of(&snapshot);
                let item = mod_api::__private::item_key_id(snapshot.item()).unwrap();
                if game.part_move_canceled(lp, from, at, item) {
                    continue;
                }
                let (source, index) = hopper.locate(slot).ok_or(())?;
                game.journal_block_entity_slot(lp, source, index);
                let Some(mut one) = game.take_one(lp, hopper, slot) else {
                    continue;
                };
                let went = part
                    .insert(
                        &mut crate::game::server_side::ServerAt {
                            g: &mut *game,
                            lp: &mut *lp,
                        },
                        tx,
                        &resource,
                        1,
                    )
                    .map_err(|_| ())?;
                if went == 1 {
                    return Ok(());
                }
                one.count = snapshot.count();
                *game.slot_mut_at(lp, hopper, slot).ok_or(())? = Some(one);
            }
            Err(())
        })
        .is_ok()
    }
    /// `HopperBlockEntity.suckInItems`: extract before choosing the first receptive hopper
    /// slot. Each nonempty storage index gets its own commit or abort.
    pub(in crate::game::server_side) fn suck_from_part(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        part: &Capability<dyn ResourceHandler<ItemResource>>,
        at: [i32; 3],
        hopper: &View,
    ) -> bool {
        if self.hopper_is_stacked(lp, hopper) {
            return false;
        }
        let into = self.container_world_pos(lp, hopper);
        for slot in 0..part.size(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        }) {
            let Some(resource) = part.resource(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                slot,
            ) else {
                continue;
            };
            use sunrise_gameplay_common::game::api_values::TryIntoEngine;
            let Ok(one) = resource.as_stack().try_into_engine(self.items()) else {
                continue;
            };
            if part.amount(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *self,
                    lp: &mut *lp,
                },
                slot,
            ) == 0
                || self.part_move_canceled(lp, at, into, &one.item)
            {
                continue;
            }
            let moved = self.storage_transaction(lp, |game, lp, tx| {
                let host: &mut dyn mod_api::ServerHost = &mut crate::game::server_side::ServerAt {
                    g: &mut *game,
                    lp: &mut *lp,
                };
                let came = part
                    .extract_at(host, tx, slot, &resource, 1)
                    .map_err(|_| ())?;
                if came != 1 {
                    return Err(());
                }
                let mut attempt = PlacementAttempt::default();
                let mut rest = one;
                for target in 0..hopper.len() {
                    match game.try_move_in_item(
                        lp,
                        Insertion::Pull,
                        hopper,
                        rest,
                        target,
                        &mut attempt,
                    ) {
                        (Some(remainder), MoveIn::Skipped) => rest = remainder,
                        (None, MoveIn::Moved) => return Ok(()),
                        _ => return Err(()),
                    }
                }
                Err(())
            });
            if moved.is_ok() {
                return true;
            }
        }
        false
    }
    /// `HopperBlockEntity.ejectItems`: into the block container in front, else
    /// a container entity there (`getContainerAt`). A capability part in front takes the
    /// container's place.
    pub(in crate::game::server_side) fn hopper_eject(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        hopper: &View,
    ) -> bool {
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        let Some(facing) = self
            .containers(lp)
            .prop(state, "facing")
            .and_then(dir_from_name)
        else {
            return false;
        };
        let front = offset(pos, facing);
        let face = facing.opposite();
        if let Some(part) = self.item_part_at(lp, front, face) {
            let at = [front.0, front.1, front.2];
            self.native_hopper_inventory_search(lp, [pos.0, pos.1, pos.2], Some(at), None);
            return self.eject_into_part(lp, hopper, &part, at);
        }
        if let Some(target) = self.containers(lp).hopper_insertion_view(front) {
            self.native_hopper_inventory_search(
                lp,
                [pos.0, pos.1, pos.2],
                Some([front.0, front.1, front.2]),
                None,
            );
            return self.eject_into(lp, pos, hopper, &target, face);
        }
        let Some(found) = self.automation_entity_at(
            lp,
            [
                f64::from(front.0) + 0.5,
                f64::from(front.1) + 0.5,
                f64::from(front.2) + 0.5,
            ],
            face,
        ) else {
            return false;
        };
        match found {
            AutomationEntity::Container(id) => {
                self.native_hopper_inventory_search(lp, [pos.0, pos.1, pos.2], None, Some(id));
                self.with_entity_container(lp, id, |g, lp, target| {
                    g.eject_into(lp, pos, hopper, target, face)
                })
                .unwrap_or(false)
            }
            AutomationEntity::Part(entity, part) => {
                self.native_hopper_inventory_search(
                    lp,
                    [pos.0, pos.1, pos.2],
                    None,
                    Some(entity.id().get()),
                );
                self.eject_into_part(lp, hopper, &part, [front.0, front.1, front.2])
            }
        }
    }
    /// Where a container is in the world for the mods: its block, or the block a chest
    /// boat or minecart is in (its view sits under a placeholder key).
    pub(in crate::game::server_side) fn container_world_pos(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        view: &View,
    ) -> [i32; 3] {
        let (x, y, z) = view.first.0;
        if x == i32::MAX - 15 && y == super::minecarts::CART_KEY_Y {
            let at = live_key(lp, z as u32)
                .filter(|&key| is_vehicle(&lp.common.lv.bodies, key))
                .and_then(|key| lp.common.lv.store.base(key))
                .map(|base| base.position());
            if let Some(p) = at {
                return [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
            }
        }
        [x, y, z]
    }
    /// `InventoryMoveItemEvent` for the item in `slot` of `holder` going from `source` to
    /// `destination`: whether a mod canceled the move. Nothing is looked up with no mod loaded.
    pub(in crate::game::server_side) fn hopper_move_canceled(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        holder: &View,
        slot: usize,
        source: &View,
        destination: &View,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::InventoryMoveItem) {
            return false;
        }
        let containers = self.containers(lp);
        let Some(stack) = containers.get(holder, slot) else {
            return false;
        };
        let mut cancel = false;
        self.native_inventory_move_item(
            lp,
            self.container_world_pos(lp, source),
            self.container_world_pos(lp, destination),
            &stack.item,
            &mut cancel,
        );
        cancel
    }
    /// The rest of `HopperBlockEntity.ejectItems`: one item into `target`.
    pub fn eject_into(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        hopper: &View,
        target: &View,
        face: Direction,
    ) -> bool {
        self.unpack_inventory_slot(lp, hopper, 0);
        if self.inventory_is_full(lp, target, face) {
            return false;
        }
        for slot in 0..hopper.len() {
            if self.hopper_move_canceled(lp, hopper, slot, hopper, target) {
                continue;
            }
            // Ask compost listeners before taking from the slot so refusals never overwrite listener edits.
            if matches!(target.kind, Kind::Composter(_))
                && mod_api::__private::listened(mod_api::HookId::CompostItem)
            {
                let (x, y, z) = target.first.0;
                if self.composter_move_from(lp, hopper, slot, [x, y, z], face == Direction::Up) {
                    self.view_changed(lp, target);
                    return true;
                }
                continue;
            }
            let Some(one) = self.take_one(lp, hopper, slot) else {
                continue;
            };
            match self.add_item(lp, Some(pos), target, one, Some(face)) {
                None => {
                    self.view_changed(lp, target);
                    return true;
                }
                Some(rest) => self.put_back(lp, hopper, slot, rest),
            }
        }
        false
    }
    /// `HopperBlockEntity.suckInItems`: from the container above, or item entities.
    pub(in crate::game::server_side) fn hopper_suck(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        hopper: &View,
    ) -> bool {
        let above = (pos.0, pos.1 + 1, pos.2);
        let at = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 1.5,
            f64::from(pos.2) + 0.5,
        ];
        if let Some(took) = self.suck_from_container(lp, above, at, hopper) {
            return took;
        }
        let above_state = lp.common.lv.world.block(above.0, above.1, above.2);
        let blocked = self.common.res.facts().get(above_state).full_collision
            && !self
                .common
                .res
                .behaviours()
                .tag("minecraft:does_not_block_hoppers")
                .is_some_and(|t| t.contains(self.common.res.behaviours().block(above_state)));
        if blocked {
            return false;
        }
        // Hopper.SUCK_AABB: the hopper bowl and the block above.
        let (min, max) = (
            [
                f64::from(pos.0),
                f64::from(pos.1) + 11.0 / 16.0,
                f64::from(pos.2),
            ],
            [
                f64::from(pos.0) + 1.0,
                f64::from(pos.1) + 2.0,
                f64::from(pos.2) + 1.0,
            ],
        );
        if let Some(columns) = self.server.item_columns.as_mut()
            && !columns.may_reach(&lp.common.lv.store, self.server.next_entity, pos.0, pos.2)
        {
            return false;
        }
        self.suck_item_entities(lp, Some(pos), hopper, min, max)
    }
    /// The container half of `HopperBlockEntity.suckInItems`: one item from the
    /// container at `above`, through its bottom face; with no block container
    /// there, from a container entity whose box meets the one around `at`
    /// (`getSourceContainerOrHandler`). `None` when there is no container. A capability part
    /// above takes the container's place.
    pub fn suck_from_container(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        above: Pos,
        at: [f64; 3],
        hopper: &View,
    ) -> Option<bool> {
        let (x, y, z) = hopper.first.0;
        if let Some(part) = self.item_part_at(lp, above, Direction::Down) {
            let above = [above.0, above.1, above.2];
            self.native_hopper_inventory_search(lp, [x, y, z], Some(above), None);
            return Some(self.suck_from_part(lp, &part, above, hopper));
        }
        let c = self.containers(lp);
        let Some(source) = c.hopper_insertion_view(above) else {
            let found = self.automation_entity_at(lp, at, Direction::Down)?;
            return match found {
                AutomationEntity::Container(id) => {
                    self.native_hopper_inventory_search(lp, [x, y, z], None, Some(id));
                    self.with_entity_container(lp, id, |g, lp, source| {
                        g.suck_from_slots(lp, None, source, hopper)
                    })
                }
                AutomationEntity::Part(entity, part) => {
                    self.native_hopper_inventory_search(
                        lp,
                        [x, y, z],
                        None,
                        Some(entity.id().get()),
                    );
                    Some(self.suck_from_part(lp, &part, [above.0, above.1, above.2], hopper))
                }
            };
        };
        self.native_hopper_inventory_search(lp, [x, y, z], Some([above.0, above.1, above.2]), None);
        if let Kind::Composter(level) = source.kind {
            if level != 8 {
                return Some(false);
            }
            // tryTakeInItemFromSlot on the OutputContainer: removeItem calls
            // its setChanged, which empties the composter, and so does the
            // second setChanged after the move or, when the hopper has no
            // room, the setItem putting the bone meal back into the detached
            // container (whose bone meal is lost with it).
            let bone_meal = bone_meal_stack().clone();
            if mod_api::__private::listened(mod_api::HookId::InventoryMoveItem) {
                let mut cancel = false;
                self.native_inventory_move_item(
                    lp,
                    [above.0, above.1, above.2],
                    self.container_world_pos(lp, hopper),
                    &bone_meal.item,
                    &mut cancel,
                );
                if cancel {
                    return Some(false);
                }
            }
            let at = BlockPos::new(above.0, above.1, above.2);
            self.with_level(lp, |b, level, ticks| b.composter_empty(level, ticks, at));
            let moved = self.add_item(lp, None, hopper, bone_meal, None).is_none();
            self.with_level(lp, |b, level, ticks| b.composter_empty(level, ticks, at));
            lp.common
                .lv
                .world
                .modified
                .insert((above.0 >> 4, above.2 >> 4));
            return Some(moved);
        }
        let source_hopper = (source.kind == Kind::Hopper).then_some(above);
        Some(self.suck_from_slots(lp, source_hopper, &source, hopper))
    }
    /// `HopperBlockEntity.tryTakeInItemFromSlot` over the `DOWN` face of `source`.
    pub(in crate::game::server_side) fn suck_from_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source_hopper: Option<Pos>,
        source: &View,
        hopper: &View,
    ) -> bool {
        let mut prepared = None;
        let mut attempt = TakeAttempt::default();
        for slot in source.slots_for_face_iter(Some(Direction::Down)) {
            self.unpack_next_inventory_part(lp, source, slot, &mut prepared);
            {
                let c = self.containers(lp);
                let Some(stack) = c.insertion_item(source, slot).map(Cow::into_owned) else {
                    continue;
                };
                let ask = TakeAsk {
                    game: self,
                    attempt: &mut attempt,
                    lp: &*lp,
                };
                if !c.can_take_into(source, slot, &stack, Direction::Down, hopper, ask) {
                    continue;
                }
            }
            if self.hopper_move_canceled(lp, source, slot, source, hopper) {
                continue;
            }
            let Some(one) = self.take_one(lp, source, slot) else {
                continue;
            };
            match self.add_item(lp, source_hopper, hopper, one, None) {
                None => {
                    self.view_changed(lp, source);
                    // JukeboxBlockEntity.removeItem -> setTheItem(EMPTY): a
                    // disc a hopper takes out stops the song.
                    if source.kind == Kind::Jukebox {
                        let (x, y, z) = source.first.0;
                        self.jukebox_taken(lp, [x, y, z]);
                    }
                    return true;
                }
                Some(rest) => {
                    self.put_back(lp, source, slot, rest);
                }
            }
        }
        false
    }
    /// The container entities (chest and hopper minecarts, chest boats) whose box meets the 1x1x1 box around `at`.
    pub(in crate::game::server_side) fn container_entities_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) -> Vec<u32> {
        let (store, bodies) = (&lp.common.lv.store, &lp.common.lv.bodies);
        let around = sunrise_core::geometry::Aabb::new(
            sunrise_core::geometry::Vec3::new(at[0] - 0.5, at[1] - 0.5, at[2] - 0.5),
            sunrise_core::geometry::Vec3::new(at[0] + 0.5, at[1] + 0.5, at[2] + 0.5),
        );
        let mut found = Vec::new();
        store.sections().visit_sections_in_aabb(around, |occupant| {
            let Some(key) = occupant.entity_key() else {
                return QueryControl::Continue;
            };
            let container = bodies.carts.get(key).is_some_and(|c| {
                matches!(
                    c.kind,
                    super::minecarts::CartKind::Chest | super::minecarts::CartKind::Hopper
                )
            }) || bodies.boats.get(key).is_some_and(|b| b.chest);
            if container
                && let (Some(b), Some(base)) = (store.bounds(key), store.base(key))
                && !base.is_removed()
            {
                let (lo, hi) = (b.min_position(), b.max_position());
                if lo.x < at[0] + 0.5
                    && hi.x > at[0] - 0.5
                    && lo.y < at[1] + 0.5
                    && hi.y > at[1] - 0.5
                    && lo.z < at[2] + 0.5
                    && hi.z > at[2] - 0.5
                {
                    found.push(base.id.get());
                }
            }
            QueryControl::Continue
        });
        found
    }
    /// The index `RandomSource.nextInt(len)` picks of `len` candidates: the level's one draw,
    /// none for no candidate.
    pub(in crate::game::server_side) fn pick_index(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        len: usize,
    ) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let pick = lp
            .common
            .lv
            .world
            .random
            .get_mut()
            .next_int_bound(len as i32)
            .unwrap_or(0);
        Some(pick as usize)
    }
    /// The entity item automation reaches around `at` from `side`, through `ENTITY_AUTOMATION`: one of
    /// the container entities the game has there, and, once a mod registered a provider for it,
    /// the entities whose mod provider answers it, picked at random as `getEntityContainer` picks, the one draw.
    /// Vanilla container entities always keep their direct path, even with a provider.
    pub(in crate::game::server_side) fn automation_entity_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        side: Direction,
    ) -> Option<AutomationEntity> {
        let vanilla = self.container_entities_at(lp, at);
        if !mod_api::has_entity_providers(&ENTITY_AUTOMATION) {
            let pick = self.pick_index(lp, vanilla.len())?;
            return Some(AutomationEntity::Container(vanilla[pick]));
        }
        let mut found: Vec<AutomationEntity> = Vec::new();
        let context = Some(side);
        let ask = |game: &mut Self,
                   lp: &mut crate::game::server_side::ServerTurn,
                   entity: EntityRef,
                   has_game_answer: bool| {
            let providers = mod_api::entity_providers(
                &ENTITY_AUTOMATION,
                &crate::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                },
                entity,
                context,
            )?;
            providers.ask(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *game,
                    lp: &mut *lp,
                },
                has_game_answer,
            )
        };
        found.extend(vanilla.iter().copied().map(AutomationEntity::Container));
        if let Some(level) = self.native_level_here(lp) {
            let min = [at[0] - 0.5, at[1] - 0.5, at[2] - 0.5];
            let max = [at[0] + 0.5, at[1] + 0.5, at[2] + 0.5];
            for entity in self
                .level_entities_in(lp, level, min, max)
                .unwrap_or_default()
            {
                if !vanilla.contains(&entity.id().get())
                    && let Some(part) = ask(self, lp, entity, false)
                {
                    found.push(AutomationEntity::Part(entity, part));
                }
            }
        }
        let pick = self.pick_index(lp, found.len())?;
        Some(found.swap_remove(pick))
    }
    /// Runs `f` on the block container at `pos`, or one entity there, with providers taking
    /// the game's slots' place when registered ahead of them.
    pub(in crate::game::server_side) fn with_container_at<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        side: Direction,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, ContainerTarget<'_>) -> R,
    ) -> Option<R> {
        if let Some(part) = self.item_part_at(lp, pos, side) {
            return Some(f(self, lp, ContainerTarget::Part(part)));
        }
        if let Some(view) = self.containers(lp).hopper_insertion_view(pos) {
            return Some(f(self, lp, ContainerTarget::View(&view)));
        }
        let centre = [
            f64::from(pos.0) + 0.5,
            f64::from(pos.1) + 0.5,
            f64::from(pos.2) + 0.5,
        ];
        match self.automation_entity_at(lp, centre, side)? {
            AutomationEntity::Container(id) => {
                self.with_entity_container(lp, id, |game, lp, view| {
                    f(game, lp, ContainerTarget::View(view))
                })
            }
            AutomationEntity::Part(_, part) => Some(f(self, lp, ContainerTarget::Part(part))),
        }
    }
    /// Runs `f` on a container entity's items under its menu's placeholder key, then hands them back.
    pub fn with_entity_container<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, &View) -> R,
    ) -> Option<R> {
        let entity = live_key(lp, id)?;
        let mut items = if lp.common.lv.bodies.carts.contains(entity) {
            self.unpack_loot(
                lp,
                sunrise_gameplay_common::game::container_loot_level::LootTarget::Cart(id),
                None,
            );
            std::mem::take(&mut lp.common.lv.bodies.carts.get_mut(entity)?.items)
        } else {
            lp.common.lv.bodies.boats.get(entity)?;
            self.unpack_boat_loot(lp, entity, false);
            std::mem::take(&mut lp.common.lv.bodies.boats.get_mut(entity)?.items)
        };
        let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32);
        let (view, open) = self.lend_items(lp, key, &mut items);
        let result = f(self, lp, &view);
        self.reclaim_items(lp, key, open, &mut items);
        if let Some(cart) = lp.common.lv.bodies.carts.get_mut(entity) {
            cart.items = items;
        } else if let Some(boat) = lp.common.lv.bodies.boats.get_mut(entity) {
            boat.items = items;
        }
        Some(result)
    }
    /// A vehicle's slots as a container under its placeholder `key`. When its
    /// menu is open the placeholder is the live copy and stays as it is.
    /// Returns the view and whether the menu was open.
    pub(in crate::game::server_side) fn lend_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        items: &mut Vec<Option<ItemStack>>,
    ) -> (View, bool) {
        let open = lp.common.lv.world.block_entities.contains_key(&key);
        if !open {
            let slots = BlockEntity::Chest(std::mem::take(items));
            lp.common.lv.world.block_entities.insert(key, slots);
        }
        let size = lp
            .common
            .lv
            .world
            .block_entities
            .get(&key)
            .map_or(0, |e| e.slots().len());
        let view = View {
            first: (key, size),
            second: None,
            kind: Kind::Generic,
            container: None,
        };
        (view, open)
    }
    /// Gives `lend_items`' slots back to the vehicle, so its own items stay
    /// the one source of truth: a menu copy that is still around (open, or
    /// left by a guest's close) gets the changed items copied to `items`.
    pub(in crate::game::server_side) fn reclaim_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        open: bool,
        items: &mut Vec<Option<ItemStack>>,
    ) {
        let slots = if open {
            lp.common.lv.world.block_entities.get(&key).cloned()
        } else {
            lp.common.lv.world.block_entities.remove(&key)
        };
        if let Some(BlockEntity::Chest(slots)) = slots {
            *items = slots;
        }
    }
    /// `HopperBlockEntity.getItemsAtAndAbove`: adds the item entities meeting the box until one is taken whole.
    pub(in crate::game::server_side) fn suck_item_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hopper_pos: Option<Pos>,
        hopper: &View,
        min: [f64; 3],
        max: [f64; 3],
    ) -> bool {
        let reach = sunrise_core::geometry::Aabb::new(
            sunrise_core::geometry::Vec3::new(min[0], min[1], min[2]),
            sunrise_core::geometry::Vec3::new(max[0], max[1], max[2]),
        );
        let mut items = Vec::new();
        lp.common
            .lv
            .store
            .sections()
            .visit_sections_in_aabb(reach, |occupant| {
                if let Some(key) = occupant.entity_key()
                    && is_item(&lp.common.lv.store, key)
                {
                    items.push(key);
                }
                QueryControl::Continue
            });
        for entity in items {
            let Some(b) = lp.common.lv.store.bounds(entity) else {
                continue;
            };
            let (lo, hi) = (b.min_position(), b.max_position());
            let inside = lo.x < max[0]
                && hi.x > min[0]
                && lo.y < max[1]
                && hi.y > min[1]
                && lo.z < max[2]
                && hi.z > min[2];
            if !inside {
                continue;
            }
            let Some(stack) = lp
                .common
                .lv
                .bodies
                .items
                .get(entity)
                .map(|e| e.stack.clone())
            else {
                continue;
            };
            let allowed = hopper_pos.is_none_or(|pos| {
                self.with_level(lp, |_, level, _| {
                    level.allow_hopper_pickup_item(
                        BlockPos::new(pos.0, pos.1, pos.2),
                        &stack.item,
                        stack.count,
                    )
                })
            });
            if !allowed {
                continue;
            }
            match self.add_item(lp, None, hopper, stack, None) {
                None => {
                    self.remove_item_entity(lp, entity);
                    return true;
                }
                Some(rest) => {
                    if let Some(item) = lp.common.lv.bodies.items.get_mut(entity) {
                        item.stack = rest;
                    }
                    self.sync_item_slots(lp, entity, true);
                }
            }
        }
        false
    }
    /// `MinecartHopper.tick`'s `tryConsumeItems` for the cart `entity`; `alive` is `isAlive` after the move.
    pub(in crate::game) fn hopper_cart_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityKey,
        cart: &mut super::minecarts::Minecart,
        alive: bool,
    ) {
        if alive && cart.kind == super::minecarts::CartKind::Hopper && cart.enabled {
            self.hopper_cart_suck(lp, entity, cart);
        }
    }
    /// `MinecartHopper.tick`'s `tryConsumeItems` for the enabled hopper cart `entity`: one item from above, else from the items over or touching it.
    pub fn hopper_cart_suck(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityKey,
        cart: &mut super::minecarts::Minecart,
    ) {
        if !self.unpack_ticked_cart_loot(lp, entity, cart) {
            return;
        }
        let Some((id, p)) = lp
            .common
            .lv
            .store
            .base(entity)
            .map(|base| (base.id.get(), base.position()))
        else {
            return;
        };
        let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32);
        let (view, open) = self.lend_items(lp, key, &mut cart.items);
        // getLevelY is the cart's y + 0.5, so its container is the block at y + 1.5.
        let above = (
            p.x.floor() as i32,
            (p.y + 1.5).floor() as i32,
            p.z.floor() as i32,
        );
        let at = [p.x, p.y + 1.5, p.z];
        let took = match self.suck_from_container(lp, above, at, &view) {
            Some(took) => took,
            None => self.suck_item_entities(
                lp,
                None,
                &view,
                [p.x - 0.5, p.y + 11.0 / 16.0, p.z - 0.5],
                [p.x + 0.5, p.y + 2.0, p.z + 0.5],
            ),
        };
        if !took && let Some(b) = lp.common.lv.store.bounds(entity) {
            // The cart's own box, inflated by 0.25 sideways.
            let (lo, hi) = (b.min_position(), b.max_position());
            self.suck_item_entities(
                lp,
                None,
                &view,
                [lo.x - 0.25, lo.y, lo.z - 0.25],
                [hi.x + 0.25, hi.y, hi.z + 0.25],
            );
        }
        self.reclaim_items(lp, key, open, &mut cart.items);
    }

    // ---- dispensers and droppers ----

    /// `DispenserBlock.dispenseFrom` / `DropperBlock.dispenseFrom`.
    pub fn dispense_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
    ) -> Result<()> {
        let key = (pos.x, pos.y, pos.z);
        let name = self.common.res.facts().get(state).name.clone();
        if &*name == "minecraft:crafter" {
            return self.crafter_dispense(lp, pos, state);
        }
        let dropper = &*name == "minecraft:dropper";
        if !dropper && &*name != "minecraft:dispenser" {
            return Ok(());
        }
        if !dropper && self.dispenser_source(lp, key).is_none() {
            log::warn!("ignoring dispense from {key:?}: no matching dispenser holder");
            return Ok(());
        }
        let Some(view) = self.containers(lp).view(key, false) else {
            return Ok(());
        };
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(key),
            None,
        );
        // DispenserBlockEntity.getRandomSlot
        let mut slot = None;
        let mut odds = 1;
        for i in 0..view.len() {
            if self.containers(lp).get(&view, i).is_some() {
                if lp
                    .common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(odds)
                    .unwrap_or(1)
                    == 0
                {
                    slot = Some(i);
                }
                odds += 1;
            }
        }
        let Some(slot) = slot else {
            self.dispenser_event(lp, 1001, key, 0);
            if !dropper {
                self.post_block_game_event(
                    lp,
                    "minecraft:block_activate",
                    [pos.x, pos.y, pos.z],
                    None,
                    Some(state),
                );
            }
            return Ok(());
        };
        let Some(facing) = self
            .containers(lp)
            .prop(state, "facing")
            .and_then(dir_from_name)
        else {
            return Ok(());
        };
        let Some(stack) = self.containers(lp).get(&view, slot).cloned() else {
            return Ok(());
        };
        let holder = lp.common.lv.world.block_entities.identity(key);
        let target = offset(key, facing);
        let mut remaining = if dropper {
            let side = facing.opposite();
            let inserted = self.with_container_at(lp, target, side, |game, lp, into| {
                // Refused moves leave the item in the dropper without dropping it, and full targets are skipped.
                let canceled = mod_api::__private::listened(mod_api::HookId::InventoryMoveItem)
                    && !game.container_target_is_full(lp, &into, side)
                    && game.dropper_move_canceled(lp, key, target, &stack.item);
                match into {
                    ContainerTarget::View(_) if canceled => ControlFlow::Continue(false),
                    ContainerTarget::Part(_) if canceled => ControlFlow::Break(()),
                    // Ask compost listeners before taking the slot so a stale stack is never written back.
                    ContainerTarget::View(into)
                        if matches!(into.kind, Kind::Composter(_))
                            && mod_api::__private::listened(mod_api::HookId::CompostItem) =>
                    {
                        let (x, y, z) = into.first.0;
                        game.journal_block_entity_slot(lp, key, slot);
                        if game.composter_move_from(
                            lp,
                            &view,
                            slot,
                            [x, y, z],
                            side == Direction::Up,
                        ) {
                            game.view_changed(lp, into);
                        }
                        ControlFlow::Break(())
                    }
                    ContainerTarget::View(into) => {
                        let one = ItemStack {
                            count: 1,
                            ..stack.clone()
                        };
                        let inserted = game.add_item(lp, None, into, one, Some(side)).is_none();
                        if inserted {
                            game.view_changed(lp, into);
                        }
                        ControlFlow::Continue(inserted)
                    }
                    ContainerTarget::Part(part) => {
                        game.dropper_into_part(lp, &part, &stack, &view, slot);
                        ControlFlow::Break(())
                    }
                }
            });
            match inserted {
                Some(ControlFlow::Break(())) => {
                    self.container_changed(lp, key);
                    return Ok(());
                }
                Some(ControlFlow::Continue(inserted)) => Some(ItemStack {
                    count: stack.count - u32::from(inserted),
                    ..stack
                })
                .filter(|s| s.count > 0),
                None => self.dispense_default_in_level(lp, key, facing, stack),
            }
        } else {
            let ControlFlow::Continue(remaining) = self.dispense_item(lp, key, facing, stack)?
            else {
                return Ok(());
            };
            remaining
        };
        // DispenserBlock.dispenseFrom calls BaseContainerBlockEntity.setItem after the
        // behaviour returns. Only this resident write limits the detached remainder's count.
        if !dropper && let Some(stack) = &mut remaining {
            stack.count = stack
                .count
                .min(self.containers(lp).max_stack_in(&view, stack));
        }
        // A listener can replace the block entity while the behaviour runs. Like the
        // vanilla BlockSource, the action owns the original row, not its replacement.
        if let Some(holder) = holder
            && lp.common.lv.world.block_entities.identity(key) == Some(holder)
        {
            self.journal_block_entity_slot(lp, key, slot);
            if let Some(entry) = self.slot_mut_at(lp, &view, slot) {
                *entry = remaining;
                if dropper {
                    self.after_commit(
                        lp,
                        sunrise_gameplay_common::game::transactions::After::Changed(key),
                    );
                } else {
                    self.after_holder_changed(lp, holder);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::game) mod item_column_tests {
    use super::ItemColumns;
    use mod_api::EntityId;
    use sunrise_core::{
        LevelKey,
        geometry::{Aabb, Vec3},
    };
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
        cold::ColdBase,
        entity_store::{EntityStore, FamilyBody, ItemBody},
        key::EntityKey,
        level_lifetime::{LevelLives, LevelRegistryPin},
        occupant::ServerOccupant,
        owner::ServerDirectory,
    };

    struct Items {
        lives: LevelLives,
        dir: ServerDirectory,
        store: EntityStore<ServerOccupant>,
    }

    impl Items {
        fn new() -> Self {
            let mut lives = LevelLives::default();
            let lifetime = lives.open(LevelKey::OVERWORLD);
            Self {
                lives,
                dir: ServerDirectory::default(),
                store: EntityStore::new(lifetime),
            }
        }
        fn add(&mut self, id: u32, x: f64, y: f64, z: f64) -> (EntityKey, Aabb) {
            let at = Vec3::new(x, y, z);
            let bounds = Aabb::new(
                Vec3::new(x - 0.125, y, z - 0.125),
                Vec3::new(x + 0.125, y + 0.25, z + 0.125),
            );
            let base = EntityBase::new(
                EntityId::new(id).expect("nonzero entity id"),
                mod_api::__private::entity_types::ITEM,
                [0, 0, 0, id as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            let pin = self.lives.pin(self.store.lifetime()).expect("open level");
            let key = self
                .store
                .edit_server_direct(&mut self.dir, pin)
                .spawn_with_body(
                    base,
                    ColdBase::new(),
                    bounds,
                    FamilyBody::Item(ItemBody::new()),
                    false,
                )
                .expect("spawn");
            (key, bounds)
        }
        fn remove(&mut self, key: EntityKey) {
            let pin = self.lives.pin(self.store.lifetime()).expect("open level");
            self.store
                .edit_server_direct(&mut self.dir, pin)
                .remove(key, RemovalReason::Discarded);
        }
    }

    fn reach_area(
        columns: &mut ItemColumns,
        items: &Items,
        newest: u32,
        (x0, x1): (i32, i32),
        (z0, z1): (i32, i32),
    ) -> bool {
        (x0..=x1).any(|x| (z0..=z1).any(|z| columns.may_reach(&items.store, newest, x, z)))
    }
    /// `hopper_suck`'s test: some item box meets the hopper's SUCK_AABB.
    fn scan(boxes: &[Aabb], (x, y, z): (i32, i32, i32)) -> bool {
        let (min, max) = (
            Vec3::new(f64::from(x), f64::from(y) + 11.0 / 16.0, f64::from(z)),
            Vec3::new(f64::from(x) + 1.0, f64::from(y) + 2.0, f64::from(z) + 1.0),
        );
        boxes.iter().any(|b| {
            let (lo, hi) = (b.min_position(), b.max_position());
            lo.x < max.x
                && hi.x > min.x
                && lo.y < max.y
                && hi.y > min.y
                && lo.z < max.z
                && hi.z > min.z
        })
    }

    #[test]
    fn items_reach_area_sees_only_the_columns_an_item_box_reaches() {
        let mut items = Items::new();
        items.add(1, 0.5, 64.0, 0.5);
        items.add(2, 40.5, 64.0, 40.5);
        assert!(!super::items_reach_area(
            &items.store,
            (100, 100),
            (100, 100)
        ));
        assert!(super::items_reach_area(&items.store, (40, 41), (39, 40)));
        assert!(!super::items_reach_area(&items.store, (2, 39), (2, 39)));
    }

    #[test]
    fn no_player_with_an_item_in_reach_is_skipped() {
        // guest_pickups' horizontal test, on every item.
        let touches = |items: &[(EntityKey, f64, f64)], p: [f64; 3]| {
            items
                .iter()
                .any(|&(_, x, z)| (x - p[0]).abs() < 1.5 && (z - p[2]).abs() < 1.5)
        };
        let mut seed = 0x0bad_5eed_u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let mut fixture = Items::new();
        let mut items: Vec<(EntityKey, f64, f64)> = Vec::new();
        let mut columns = ItemColumns::default();
        let (mut skipped, mut found, mut newest) = (0, 0, 0);
        for round in 1..4001u32 {
            if round % 25 == 0 {
                // On column edges as often as not.
                let mut at = || {
                    let v = next(40.0) - 20.0;
                    if next(1.0) < 0.5 { v.round() } else { v }
                };
                let (x, z) = (at(), at());
                let (key, _) = fixture.add(round, x, 64.0, z);
                items.push((key, x, z));
                newest = round;
            } else if round % 101 == 0 && !items.is_empty() {
                let (key, _, _) = items.remove(next(items.len() as f64) as usize);
                fixture.remove(key);
            }
            let p = [next(44.0) - 22.0, 64.0, next(44.0) - 22.0];
            let reach = reach_area(
                &mut columns,
                &fixture,
                newest,
                ((p[0] - 1.5).floor() as i32, (p[0] + 1.5).floor() as i32),
                ((p[2] - 1.5).floor() as i32, (p[2] + 1.5).floor() as i32),
            );
            let touching = touches(&items, p);
            assert!(
                reach || !touching,
                "round {round}: skipped a player touching an item"
            );
            skipped += usize::from(!reach);
            found += usize::from(touching);
        }
        assert!(
            skipped > 1000 && found > 100,
            "skipped {skipped}, found {found}"
        );
    }

    #[test]
    fn no_hopper_with_an_item_over_it_is_skipped() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let mut fixture = Items::new();
        let mut items: Vec<(EntityKey, Aabb)> = Vec::new();
        let mut columns = ItemColumns::default();
        let mut next_id = 0;
        let mut skipped = 0;
        for round in 0..3000 {
            // Items come and go as hoppers take them and crafters drop them.
            match round % 5 {
                0 | 1 => {
                    next_id += 1;
                    // On edges too: a quarter of them sit on a block line.
                    let snap = |v: f64, edge: bool| if edge { v.floor() + 0.125 } else { v };
                    let edge = round % 4 == 0;
                    items.push(fixture.add(
                        next_id,
                        snap(next(24.0) - 12.0, edge),
                        64.0,
                        snap(next(24.0) - 12.0, edge),
                    ));
                }
                2 if !items.is_empty() => {
                    let i = next(items.len() as f64) as usize;
                    fixture.remove(items.remove(i).0);
                }
                _ => {}
            }
            let hopper = (next(26.0) as i32 - 13, 63, next(26.0) as i32 - 13);
            let reach = columns.may_reach(&fixture.store, next_id, hopper.0, hopper.2);
            let boxes: Vec<Aabb> = items.iter().map(|&(_, b)| b).collect();
            let found = scan(&boxes, hopper);
            assert!(
                reach || !found,
                "round {round}: skipped a hopper with an item over it"
            );
            skipped += usize::from(!reach);
        }
        assert!(skipped > 1000, "skipped only {skipped}");
    }
}

#[cfg(test)]
pub(in crate::game) mod mod_container_tests {
    use super::{Kind, ModContainer, View, room};
    use std::sync::Arc;
    use sunrise_core::geometry::Direction;
    use sunrise_items::items::ItemStack;

    /// A mod's container reaches the slots its block names for each face;
    /// without a face, every slot.
    #[test]
    fn mod_container_slots_by_face() {
        let mut faces: [Vec<usize>; 6] = Default::default();
        faces[Direction::Up as usize] = vec![0];
        faces[Direction::Down as usize] = vec![2];
        faces[Direction::North as usize] = vec![1];
        let view = View {
            first: ((0, 0, 0), 3),
            second: None,
            kind: Kind::Mod,
            container: Some(Arc::new(ModContainer {
                slots: 3,
                faces,
                inputs: vec![0, 1],
                outputs: vec![2],
                menu: None,
                items_path: Vec::new(),
                insert_rules: Vec::new(),
            })),
        };
        assert_eq!(
            view.slots_for_face_iter(Some(Direction::Up))
                .collect::<Vec<_>>(),
            [0]
        );
        assert_eq!(
            view.slots_for_face_iter(Some(Direction::Down))
                .collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(
            view.slots_for_face_iter(Some(Direction::North))
                .collect::<Vec<_>>(),
            [1]
        );
        assert!(
            view.slots_for_face_iter(Some(Direction::East))
                .next()
                .is_none()
        );
        assert_eq!(
            view.slots_for_face_iter(None).collect::<Vec<_>>(),
            [0, 1, 2]
        );
    }

    /// A slot takes no more than its container's limit and the item's: one book into a chiseled
    /// bookshelf slot of 64 offered, a chest slot 64 and then the rest of 64.
    #[test]
    fn a_slot_takes_up_to_its_containers_limit() {
        let books = |count| ItemStack {
            item: "minecraft:book".into(),
            count,
            damage: 0,
            extra: None,
        };
        let limit = |kind| {
            let view = View {
                first: ((0, 0, 0), 6),
                second: None,
                kind,
                container: None,
            };
            view.slot_limit().min(64)
        };
        assert_eq!(room(limit(Kind::Bookshelf), None, &books(64)), 1);
        assert_eq!(room(limit(Kind::Jukebox), None, &books(64)), 1);
        assert_eq!(room(limit(Kind::Generic), None, &books(64)), 64);
        assert_eq!(room(limit(Kind::Generic), Some(&books(60)), &books(64)), 4);
    }
}

#[cfg(test)]
pub(in crate::game) mod capacity_tests {
    use super::{Containers, Kind, LevelEntities, View};
    use sunrise_core::fast_hash::FxHashSet;
    use sunrise_items::items::ItemStack;
    use sunrise_level::{brewing::Brewing, containers::BlockEntity};

    /// A one-item slot answers its capacity as if empty (NeoForge's `getCapacityAsLong`), so a
    /// write may swap what it holds, while it takes nothing more now: a jukebox's disc, a
    /// chiseled bookshelf's book and a brewing stand's bottle.
    #[test]
    fn a_full_one_item_slot_still_has_room_for_a_replacement() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("block-behaviours.json").exists() {
            return;
        }
        let assets = sunrise_level::assets::Assets::load(&root).unwrap();
        let registry = assets.registry;
        let facts = sunrise_items::blocks::BlockFacts::load(&root, registry).unwrap();
        let overlay = &sunrise_world::loot::PackOverlay::NONE;
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let items =
            sunrise_items::items::Items::load(&root, registry, &facts, overlay, &defaults).unwrap();
        let behaviours = sunrise_world::level::Behaviours::load(registry, &root).unwrap();
        let brewing = Brewing {
            recipes: Vec::new(),
            reagents: FxHashSet::default(),
            inputs: FxHashSet::from_iter(["minecraft:potion".to_owned()]),
        };
        let air = registry.default_state("minecraft:air").unwrap();
        let mut world = sunrise_level::world::World::new(air, 0);
        let cases = [
            (
                "minecraft:jukebox",
                Kind::Jukebox,
                1,
                "minecraft:music_disc_cat",
                "minecraft:music_disc_13",
            ),
            (
                "minecraft:chiseled_bookshelf",
                Kind::Bookshelf,
                6,
                "minecraft:book",
                "minecraft:enchanted_book",
            ),
            (
                "minecraft:brewing_stand",
                Kind::Brewing,
                5,
                "minecraft:potion",
                "minecraft:potion",
            ),
        ];
        for (x, &(block, _, _, held, _)) in (0..).zip(&cases) {
            let mut entity = BlockEntity::for_block(block).unwrap();
            entity.slots_mut()[0] = Some(ItemStack::new(held, 1));
            world.block_entities.insert((x, 64, 0), entity);
        }
        let mut lives = sunrise_sim::store::level_lifetime::LevelLives::default();
        let store = sunrise_sim::store::entity_store::EntityStore::<
            sunrise_sim::store::occupant::ServerOccupant,
        >::new(lives.open(sunrise_core::LevelKey::OVERWORLD));
        let bodies = super::LevelBodies::default();
        let c = Containers {
            store: LevelEntities::Server(&store),
            bodies: &bodies,
            world: &world,
            behaviours: &behaviours,
            items: &items,
            registry,
            brewing: Some(&brewing),
        };
        for (x, &(block, kind, len, _, offered)) in (0..).zip(&cases) {
            let view = View {
                first: ((x, 64, 0), len),
                second: None,
                kind,
                container: None,
            };
            let offered = ItemStack::new(offered, 1);
            assert_eq!(c.capacity(&view, 0, &offered), 1, "{block}");
            assert_eq!(c.planning_room(&view, 0, &offered), 0, "{block}");
            assert_eq!(
                c.capacity(&view, 0, &ItemStack::new("minecraft:stick", 1)),
                0,
                "{block}"
            );
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
