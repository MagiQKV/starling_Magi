//! `ComposterBlock`: compostable items go in by hand (`useItemOn`) or
//! through its input container (hoppers, droppers, crafters above), and the
//! fill feedback of level event 1500 (`handleFill`). Emptying a full
//! composter by hand is `useWithoutItem` in sunrise-world.
use super::commands::{Target, compute::ComputeContext};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::composter_data::{Effects, is_composter};
use sunrise_gameplay_common::game::machine_containers::View;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::villager;
use sunrise_sim::store::key::EntityKey;

/// What a player's use of an item on a composter came to (`ComposterBlock::useItemOn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposterUse {
    /// Not the composter's: the use goes on to the next handler.
    Pass,
    /// The composter took the action: the arm swings.
    Used,
    /// A mod refused it, or changed what it was decided on: the click is spent with no swing.
    Refused,
}

/// `ComposterBlock.addLayer`'s BLOCK_INTERACT loot context: no THIS_ENTITY, ORIGIN = `Vec3.atCenterOf(pos)`.
fn add_layer_context(pos: [i32; 3], interacting: Option<Target>) -> ComputeContext {
    ComputeContext {
        block: Some(pos),
        target: None,
        interacting,
        without_this: Some(pos.map(|c| f64::from(c) + 0.5)),
    }
}

impl crate::game::ServerGame<'_> {
    /// The composter's `level` at `pos`, None when it isn't a composter.
    pub fn composter_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<i32> {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let s = self.common.pack.assets.registry.state(state)?;
        if !is_composter(&s.name) {
            return None;
        }
        s.properties.get("level")?.parse().ok()
    }
    /// The item's `compostable` layers provider.
    fn compostable(&self, stack: &ItemStack) -> Option<serde_json::Value> {
        self.items().get(&stack.item)?.compostable.clone()
    }
    /// The shared `ComposterBlock.addLayer` block-interaction loot context and level random.
    fn composter_layers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        provider: &serde_json::Value,
        interacting: Option<Target>,
    ) -> i32 {
        let context = add_layer_context(pos, interacting);
        self.provider_int(lp, provider, &context).unwrap_or(0)
    }

    /// ComposterWrapper's private transactional random, using the unchanged vanilla layers
    /// provider. Sunrise initializes the owner from the current level stream once; it never
    /// advances or rewinds the regular level stream while evaluating this capability.
    pub fn composter_transactional_layers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        provider: &serde_json::Value,
    ) -> i32 {
        let mut random = self.take_composter_random(lp, pos);
        let context = add_layer_context(pos, None);
        let layers = self
            .provider_int_with(lp, provider, &context, &mut random)
            .unwrap_or(0);
        self.put_composter_random(lp, pos, random);
        layers
    }
    /// `ComposterBlock.addLayer` and level event 1500 for immediate vanilla callers.
    fn composter_add(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        layers: &serde_json::Value,
        interacting: Option<Target>,
    ) -> bool {
        let layers = self.composter_layers(lp, pos, layers, interacting);
        let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let after = self.with_level(lp, |b, level, ticks| {
            b.composter_insert(level, ticks, at, layers)
        });
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        // The game event and level event 1500 happen here, before the caller goes on.
        let _ = self.server_process_level_events(lp);
        after != before
    }
    /// Asks the mods whether `item` may go into the composter at `pos` at `level`: true when one cancelled it, or the listener changed the composter or the player's hand from `held`.
    fn compost_stopped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        item: &str,
        level: i32,
        held: Option<&ItemStack>,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::CompostItem) {
            return false;
        }
        let mut cancel = false;
        self.native_compost_item(lp, pos, item, &mut cancel);
        cancel
            || self.composter_level(lp, pos) != Some(level)
            || held.is_some_and(|held| self.common.held(&lp.common) != Some(held))
    }
    /// `ComposterBlock::useItemOn` with the main-hand stack: `Used` when it consumed the action (SUCCESS; a full composter falls through to `useWithoutItem`).
    pub fn use_composter(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        held: Option<&ItemStack>,
    ) -> ComposterUse {
        let Some(level) = self.composter_level(lp, pos) else {
            return ComposterUse::Pass;
        };
        let Some(stack) = held else {
            return ComposterUse::Pass;
        };
        let Some(layers) = self.compostable(stack) else {
            return ComposterUse::Pass;
        };
        if level >= 8 {
            return ComposterUse::Pass;
        }
        if level < 7 {
            // A refused item changes nothing: the click is spent, no trigger or stat follows.
            if self.compost_stopped(lp, pos, &stack.item, level, Some(stack)) {
                return ComposterUse::Refused;
            }
            self.composter_add(lp, pos, &layers, Some(Target::Player));
            self.award_stat(lp, "used", &stack.item, 1);
            self.consume_held(lp);
        }
        // ServerPlayerGameMode.useItemOn: the action was consumed.
        self.trigger_block(lp, "minecraft:item_used_on_block", pos, stack);
        ComposterUse::Used
    }
    /// The composter's level and the layers one of `stack` adds through the `InputContainer`, or `None` when it takes none.
    fn composter_input(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        stack: &ItemStack,
        from_above: bool,
    ) -> Option<(i32, serde_json::Value)> {
        let level = self.composter_level(lp, pos)?;
        if !from_above || level >= 7 {
            return None;
        }
        Some((level, self.compostable(stack)?))
    }
    /// Moves one item from `slot` of `source` into the composter's `InputContainer`, asking the mods before it leaves the slot: whether it went.
    pub(in crate::game) fn composter_move_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: &View,
        slot: usize,
        pos: [i32; 3],
        from_above: bool,
    ) -> bool {
        let Some(stack) = self.containers(lp).get(source, slot).cloned() else {
            return false;
        };
        let Some((level, layers)) = self.composter_input(lp, pos, &stack, from_above) else {
            return false;
        };
        let holder = lp.common.lv.world.block_entities.identity(source.first.0);
        if self.compost_stopped(lp, pos, &stack.item, level, None)
            || lp.common.lv.world.block_entities.identity(source.first.0) != holder
            || self.containers(lp).get(source, slot) != Some(&stack)
            || self.take_one(lp, source, slot).is_none()
        {
            return false;
        }
        self.composter_add(lp, pos, &layers, None);
        true
    }
    /// `HopperBlockEntity.addItem` into the composter's `InputContainer`
    /// (levels 0 to 6; one item, compostable, from above): the remainder.
    pub(in crate::game) fn composter_container_insert(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        mut stack: ItemStack,
        from_above: bool,
    ) -> Option<ItemStack> {
        let Some((level, layers)) = self.composter_input(lp, pos, &stack, from_above) else {
            return Some(stack);
        };
        // A refused item stays with the caller, as a full composter's would.
        if self.compost_stopped(lp, pos, &stack.item, level, None) {
            return Some(stack);
        }
        // InputContainer.getMaxStackSize is 1: one item goes in, and its
        // setChanged composts it at once.
        stack.count -= 1;
        self.composter_add(lp, pos, &layers, None);
        (stack.count > 0).then_some(stack)
    }

    /// `InputContainer.setChanged` through an ITEMS port. Slot acceptance and the one-item
    /// limit are the shared container rules; only the state write and feedback are deferred.
    pub(in crate::game::server_side) fn composter_capability_insert(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        stack: &ItemStack,
    ) -> bool {
        if self.composter_level(lp, pos).is_none_or(|level| level >= 7) {
            return false;
        }
        let Some(provider) = self.compostable(stack) else {
            return false;
        };
        let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let layers = self.composter_transactional_layers(lp, pos, &provider);
        let after = self
            .common
            .res
            .behaviours()
            .composter_state_after_layers(before, layers);
        if after != before && !self.journal_set_block(lp, pos, after) {
            return false;
        }
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::Composter(Effects::Insert {
                pos,
                before,
                after,
            }),
        );
        true
    }

    /// `OutputContainer.setChanged` through an ITEMS port: no item entity or hand sound.
    pub(in crate::game::server_side) fn composter_capability_extract(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        max: u32,
    ) -> Option<ItemStack> {
        if max == 0 || self.composter_level(lp, pos) != Some(8) {
            return None;
        }
        let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let after = self
            .common
            .res
            .behaviours()
            .composter_state_after_extract(before);
        if !self.journal_set_block(lp, pos, after) {
            return None;
        }
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::Composter(Effects::Empty {
                pos,
                after,
            }),
        );
        Some(ItemStack::new("minecraft:bone_meal", 1))
    }

    pub(in crate::game) fn commit_composter_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effects: Effects,
    ) {
        self.with_level(lp, |b, level, ticks| match effects {
            Effects::Insert { pos, before, after } => {
                b.composter_insert_effects(
                    level,
                    ticks,
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    before,
                    after,
                );
            }
            Effects::Empty { pos, after } => {
                b.composter_empty_effects(
                    level,
                    ticks,
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    after,
                );
            }
        });
        let _ = self.server_process_level_events(lp);
    }
    /// `WorkAtComposter.compostItems` for the villager at `mob`: a full
    /// composter is emptied, then up to 20 wheat or beetroot seeds go in
    /// (keeping 10 of each kind) until the composter reaches level 7. Level
    /// event 1500 plays once, at the end.
    pub(in crate::game::server_side) fn villager_compost_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        pos: [i32; 3],
    ) {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let Some(mut before) = self.composter_level(lp, pos) else {
            return;
        };
        if before == 8 {
            self.with_level(lp, |b, level, ticks| b.composter_extract(level, ticks, at));
            let _ = self.server_process_level_events(lp);
            before = 0;
        }
        let mut remaining = 20;
        let mut amounts: Vec<(std::sync::Arc<str>, i32)> = Vec::new();
        // Pin one world generation for the whole work batch, including callbacks.
        let maps = std::sync::Arc::clone(self.mob_map_snapshot());
        let slots = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .and_then(villager::ext)
            .map_or(0, |e| e.inventory.len());
        'slots: for slot in (0..slots).rev() {
            if remaining <= 0 {
                break;
            }
            let Some(stack) = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .map(|m| villager::ext_mut(m).inventory[slot].clone())
            else {
                break 'slots;
            };
            if !maps.villager_compostable(&stack.item) {
                continue;
            }
            let known = amounts.iter().position(|(item, _)| *item == stack.item);
            let total = known.map_or(0, |k| amounts[k].1) + stack.count as i32;
            match known {
                Some(k) => amounts[k].1 = total,
                None => amounts.push((stack.item.clone(), total)),
            }
            let uses = (total - 10).min(remaining).min(stack.count as i32);
            if uses <= 0 {
                continue;
            }
            remaining -= uses;
            for _ in 0..uses {
                self.villager_insert_item(lp, key, slot, &stack, pos);
                if self.composter_level(lp, pos) == Some(7) {
                    break 'slots;
                }
            }
        }
        let after = self.composter_level(lp, pos).unwrap_or(before);
        self.with_level(lp, |b, level, ticks| {
            b.composter_fill_effects(level, ticks, at, after != before)
        });
        let _ = self.server_process_level_events(lp);
    }
    /// `ComposterBlock.insertItem` with a villager's stack: below level 7 a
    /// compostable item is used up and may add a layer.
    fn villager_insert_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        slot: usize,
        stack: &ItemStack,
        pos: [i32; 3],
    ) {
        if self.composter_level(lp, pos).is_none_or(|level| level >= 7) {
            return;
        }
        let Some(layers) = self.compostable(stack) else {
            return;
        };
        let interacting = lp
            .common
            .lv
            .store
            .base(key)
            .map(|b| Target::Mob(b.id.get()));
        let layers = self.composter_layers(lp, pos, &layers, interacting);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(lp, |b, level, ticks| {
            b.composter_layer(level, ticks, at, layers)
        });
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        let _ = self.server_process_level_events(lp);
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let inventory = &mut villager::ext_mut(mob).inventory;
        inventory[slot].count -= 1;
        if inventory[slot].count == 0 {
            inventory.remove(slot);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
