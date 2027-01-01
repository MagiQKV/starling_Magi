//! Dispenser behaviours: `DispenserBlock.getDispenseMethod(..).dispense` with
//! every `DispenseItemBehavior` registration of vanilla that Sunrise has the
//! entities for. A behaviour returns what is left in the slot and the level
//! event it plays (`DefaultDispenseItemBehavior.dispense` then plays that
//! event and the smoke animation, event 2000).
#[allow(unused_imports)]
use super::{Dim, item_abilities::ability};
use crate::game::loot_facts::{level_id_for_loan, loot_operands};
use crate::game::server_side::acting_state::mob_key_of;
use crate::game::server_side::creatures_server::borrowed_tick::{lend_mob_synced, mob_synced_ref};
#[allow(unused_imports)]
use crate::game::server_side::lan_entities::advance_entity_id_counter;
use crate::game::server_side::level_loan::LevelLoanScope;
#[allow(unused_imports)]
use mod_api::{EntityId, LevelRef, LevelWriteError, SoundSource};
#[allow(unused_imports)]
use std::ops::ControlFlow;
use sunrise_core::identifier::Identifier;
#[allow(unused_imports)]
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay::dispense_rules::{
    CLICK, Dispensed, FAIL, Pos, Slot, body_equipment_species, equip_sound, mob_set_slot,
    mob_slot_item, offset, tipped_effect,
};
#[allow(unused_imports)]
use sunrise_gameplay::dispense_rules::{
    LAUNCH, block_box, data_value, mob_can_dispenser_equip, mob_can_use_slot, overlaps,
    section_order, shrink, step, y_rot,
};
#[allow(unused_imports)]
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEnginePreservingCount};
#[allow(unused_imports)]
use sunrise_gameplay_common::game::level_sounds_common::LevelSound;
use sunrise_gameplay_common::game::spill_common;
use sunrise_gameplay_common::game::tool_modification::ToolModificationGameExt1 as _;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
    occupant::ServerOccupant,
};
use sunrise_world::loot::access::{
    LootFacts, LootOps, LootParam, LootSequences, LootStreams, ParamSet,
};
use sunrise_world::loot::{LootAbilityTool, LootToolAccess, eval};
#[allow(unused_imports)]
use sunrise_world::{
    fluid::FluidKind,
    level::{PlaceContext, PlacementSource},
    registry::BlockStateId,
};
#[allow(unused_imports)]
use {
    sunrise_game_data::Result, sunrise_items::items::ItemStack, sunrise_items::items::Items,
    sunrise_level::block_entities::BlockEntityIdentity, sunrise_level::collisions::SceneCollisions,
    sunrise_level::containers::BlockEntity, sunrise_level::particle_options::ParticleOptions,
    sunrise_level::particle_options::ParticleType, sunrise_sim::mobs::Species,
    sunrise_sim::mobs::equip::equippable, sunrise_sim::mobs::sulfur_cube,
    sunrise_sim::projectiles::Projectile, sunrise_sim::projectiles::ProjectileKind,
};

/// A behaviour returns a detached stack; the dispenser applies the slot limit afterwards.
pub fn mod_dispensed(
    (stack, event): mod_api::Dispensed,
    items: &Items,
) -> std::result::Result<Dispensed, mod_api::StackWriteError> {
    let stack = stack
        .as_ref()
        .map(|stack| stack.try_into_engine_preserving_count(items))
        .transpose()?;
    Ok((stack, event))
}

thread_local! {
    /// `OptionalDispenseItemBehavior.success` of the registered behaviours
    /// that leave it unset on some paths (brush, TNT, honeycomb, chest).
    /// Vanilla keeps one behaviour instance per item for the whole run, so
    /// there the flag carries over from that item's previous dispense.
    // LOOKUP
    pub(in crate::game) static SUCCESS: std::cell::RefCell<sunrise_level::fast_hash::FxHashMap<&'static str, bool>> =
        std::cell::RefCell::new(sunrise_level::fast_hash::FxHashMap::default());
}
pub(in crate::game) fn set_success(behaviour: &'static str, success: bool) {
    SUCCESS.with(|s| s.borrow_mut().insert(behaviour, success));
}
/// The level event `OptionalDispenseItemBehavior.playSound` plays for the flag.
pub(in crate::game) fn optional_event(behaviour: &'static str) -> i32 {
    if SUCCESS.with(|s| s.borrow().get(behaviour).copied().unwrap_or(true)) {
        CLICK
    } else {
        FAIL
    }
}

/// Entities `getEntitiesOfClass(.., AABB(pos))` can find.
#[derive(Clone, Copy)]
pub(in crate::game) enum Target {
    Player,
    /// A server player, by connection: the integrated owner and every guest.
    Guest(u32),
    Mob(EntityKey),
    Stand(EntityKey),
}

/// The wire id of the live entity `key` names.
fn key_id(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> Option<u32> {
    Some(lp.common.lv.store.base(key)?.id.get())
}

/// The position of the live entity `key` names.
fn key_position(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> Option<Vec3> {
    Some(lp.common.lv.store.base(key)?.position())
}

#[derive(Clone, Copy)]
pub(in crate::game) struct DispenseSource {
    pub(in crate::game) dim: Dim,
    pub(in crate::game) pos: Pos,
    pub(in crate::game) holder: Option<BlockEntityIdentity>,
}

pub(in crate::game) struct DispenseScope<'a, 'g> {
    pub(in crate::game) game: &'a mut crate::game::ServerGame<'g>,
    pub(in crate::game) outer: Option<DispenseSource>,
}

impl Drop for DispenseScope<'_, '_> {
    fn drop(&mut self) {
        self.game.server.dispense_source = self.outer.take();
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn block_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: Pos,
    ) -> BlockStateId {
        lp.common.lv.world.block(p.0, p.1, p.2)
    }
    pub(in crate::game::server_side) fn water_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: Pos,
    ) -> bool {
        matches!(
            self.res.behaviours().fluid_kind(self.block_at(lp, p)),
            FluidKind::Water | FluidKind::FlowingWater
        )
    }
    pub(in crate::game) fn center(p: Pos) -> [f64; 3] {
        [
            f64::from(p.0) + 0.5,
            f64::from(p.1) + 0.5,
            f64::from(p.2) + 0.5,
        ]
    }
    pub(in crate::game) fn pos_of(p: Pos) -> BlockPos {
        BlockPos::new(p.0, p.1, p.2)
    }

    /// Publish dispenser feedback after commit so the client plays its sound and smoke once.
    pub(in crate::game) fn dispenser_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        pos: Pos,
        data: i32,
    ) {
        if self.has_open_transaction() {
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::DispenseEvent(id, pos, data),
            );
            return;
        }
        self.server_level_event_at(lp, id, [pos.0, pos.1, pos.2], data);
    }

    // ---- DefaultDispenseItemBehavior ----

    /// `DispenserBlock.getDispensePosition(source, scale, offset)`; vanilla adds
    /// `scale * step + offset` first, then adds that sum to the block centre.
    pub(in crate::game::server_side) fn dispense_position(
        pos: Pos,
        facing: Direction,
        scale: f64,
        offset: [f64; 3],
    ) -> Vec3 {
        let s = step(facing);
        let c = Self::center(pos);
        Vec3::new(
            c[0] + (scale * f64::from(s[0]) + offset[0]),
            c[1] + (scale * f64::from(s[1]) + offset[1]),
            c[2] + (scale * f64::from(s[2]) + offset[2]),
        )
    }
    /// `DefaultDispenseItemBehavior.spawnItem` at `getDispensePosition`.
    pub(in crate::game::server_side) fn prepared_dispensed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> spill_common::Spawn {
        let s = step(facing);
        let p = Self::dispense_position(pos, facing, 0.7, [0.0; 3]);
        let mut at = [p.x, p.y, p.z];
        at[1] -= if s[1] != 0 { 0.125 } else { 0.156_25 };
        // Vanilla constructs the entity and samples the source level's RNG before adding it.
        // Keep those draws in order even when publication is deferred by the journal.
        let random = spill_common::prepare_item_random(None);
        let r = lp.common.lv.world.random.get_mut();
        let pow = r.next_double() * 0.1 + 0.2;
        let spread = 0.017_227_5 * 6.0;
        let v = [
            r.triangle(f64::from(s[0]) * pow, spread),
            r.triangle(0.2, spread),
            r.triangle(f64::from(s[2]) * pow, spread),
        ];
        spill_common::Spawn {
            random: Some(random),
            stack,
            pos: at,
            motion: Some(v),
            delay: 0,
        }
    }

    pub(in crate::game::server_side) fn spawn_dispensed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) {
        let spawn = self.prepared_dispensed(lp, pos, facing, stack);
        self.commit_dispensed(lp, pos, facing, spawn, false);
    }

    pub(in crate::game::server_side) fn stage_dispensed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
        play_events: bool,
    ) {
        let spawn = self.prepared_dispensed(lp, pos, facing, stack);
        if self.has_open_transaction() {
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::DispenserDrop {
                    pos,
                    facing,
                    spawn: Box::new(spawn),
                    play_events,
                },
            );
        } else {
            self.commit_dispensed(lp, pos, facing, spawn, play_events);
        }
    }

    pub(in crate::game) fn commit_dispensed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        spawn: spill_common::Spawn,
        play_events: bool,
    ) {
        self.add_item_entity_prepared(
            lp,
            spawn.stack,
            spawn.pos,
            spawn.motion,
            spawn.delay,
            spawn.random,
        );
        if play_events {
            self.commit_dispense_feedback(lp, pos, facing, CLICK);
        }
    }

    pub(in crate::game) fn commit_dispense_feedback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        event: i32,
    ) {
        self.dispenser_event(lp, event, pos, 0);
        self.dispenser_event(lp, 2000, pos, data_value(facing));
    }

    /// `DefaultDispenseItemBehavior.execute`: drop one item.
    pub(in crate::game) fn default_execute(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
    ) -> Option<ItemStack> {
        let one = ItemStack {
            count: 1,
            ..stack.clone()
        };
        stack.count -= 1;
        self.stage_dispensed(lp, pos, facing, one, false);
        (stack.count > 0).then_some(stack)
    }

    /// Sunrise represents a DispenserBlockEntity as the dispenser state and a slot holder.
    pub(super) fn dispenser_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<u64> {
        if !lp.common.lv.world.loaded(pos.0, pos.2)
            || self.dispenser_block_name(lp, pos).as_ref() != "minecraft:dispenser"
            || !matches!(lp.common.lv.world.block_entities.get(&pos), Some(holder @ BlockEntity::Chest(_)) if holder.fits("minecraft:dispenser"))
        {
            return None;
        }
        lp.common.lv.world.block_entities.generation(&pos)
    }
    pub(in crate::game) fn level_dispense_default(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        [x, y, z]: [i32; 3],
        facing: Direction,
        stack: mod_api::ItemStack,
    ) -> std::result::Result<Option<mod_api::ItemStack>, LevelWriteError> {
        let stack = stack
            .try_into_engine_preserving_count(self.items())
            .map_err(LevelWriteError::InvalidStack)?;
        let left = self.in_handle_level(
            lp,
            level,
            LevelWriteError::Unavailable,
            LevelWriteError::Stale,
            |game, lp| {
                if game.common.transactions.overlaps(lp.common.lv.dim()) {
                    return Err(LevelWriteError::Unsettled);
                }
                game.while_suspended(lp, |game, lp| {
                    let pos = (x, y, z);
                    game.dispenser_source(lp, pos)
                        .ok_or(LevelWriteError::InvalidDispenser)?;
                    Ok((stack.count != 0)
                        .then(|| game.default_execute(lp, pos, facing, stack))
                        .flatten())
                })
            },
        )?;
        left.try_into_api()
            .map_err(|error| LevelWriteError::InvalidStack(error.into_write_error()))
    }

    pub(in crate::game) fn level_dispense_with_remainder(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        [x, y, z]: [i32; 3],
        facing: Direction,
        stack: mod_api::ItemStack,
        remainder: mod_api::ItemStack,
    ) -> std::result::Result<Option<mod_api::ItemStack>, LevelWriteError> {
        let stack = stack
            .try_into_engine_preserving_count(self.items())
            .map_err(LevelWriteError::InvalidStack)?;
        let remainder = remainder
            .try_into_engine_preserving_count(self.items())
            .map_err(LevelWriteError::InvalidStack)?;
        let left = self.in_handle_level(
            lp,
            level,
            LevelWriteError::Unavailable,
            LevelWriteError::Stale,
            |game, lp| {
                if game.common.transactions.overlaps(lp.common.lv.dim()) {
                    return Err(LevelWriteError::Unsettled);
                }
                game.while_suspended(lp, |game, lp| {
                    let pos = (x, y, z);
                    game.dispenser_source(lp, pos)
                        .ok_or(LevelWriteError::InvalidDispenser)?;
                    if stack.count == 0 {
                        return Ok(None);
                    }
                    Ok(game.consume_with_remainder(lp, pos, facing, stack, remainder))
                })
            },
        )?;
        left.try_into_api()
            .map_err(|error| LevelWriteError::InvalidStack(error.into_write_error()))
    }
    /// `DefaultDispenseItemBehavior.addToInventoryOrDispense` for a mod's dispense helper, in the
    /// level in place: refuses a client, another dimension or an unloaded chunk.
    pub(in crate::game) fn dispense_add_remainder(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dimension: &str,
        pos: [i32; 3],
        facing: Direction,
        remainder: ItemStack,
    ) -> std::result::Result<(), mod_api::LevelWriteError> {
        if !(self.server.serving.is_some() || self.common.options.dedicated.is_some())
            || dimension != lp.common.lv.dim().id()
            || !lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(pos[0] >> 4, pos[2] >> 4))
        {
            return Err(mod_api::LevelWriteError::Unavailable);
        }
        self.add_to_inventory_or_dispense(lp, (pos[0], pos[1], pos[2]), facing, remainder);
        Ok(())
    }
    /// `new DefaultDispenseItemBehavior().dispense(..)` including its events.
    pub(in crate::game) fn dispense_default_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Option<ItemStack> {
        let left = self.default_execute(lp, pos, facing, stack);
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::DispenserFeedback {
                pos,
                facing,
                event: CLICK,
            },
        );
        left
    }
    /// `DefaultDispenseItemBehavior.addToInventoryOrDispense`: inserts `remainder` into the
    /// dispenser (`insertItem`) or drops what does not fit with the dispenser click and smoke.
    /// Journals each slot write and defers dropped items and level events while a storage
    /// transaction is open.
    pub fn add_to_inventory_or_dispense(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        mut rest: ItemStack,
    ) {
        if rest.count == 0 {
            return;
        }
        let max = self.containers(lp).max_stack(&rest);
        let resident = lp.common.lv.world.block_entities.identity(pos);
        // Like BlockSource, a running behaviour retains its original dispenser even if
        // the transfer or its commit listeners replace the block. A stand-alone helper
        // call has no BlockSource and uses the currently resident container.
        let holder = match self.server.dispense_source {
            Some(source) if source.dim == lp.common.lv.dim() && source.pos == pos => source.holder,
            _ => resident,
        };
        let slots = lp
            .common
            .lv
            .world
            .block_entities
            .get(&pos)
            .filter(|_| holder == resident)
            .map_or(0, |entity| entity.slots().len());
        let mut set_item = false;
        for slot in 0..slots {
            let room = lp
                .common
                .lv
                .world
                .block_entities
                .get(&pos)
                .and_then(|entity| entity.slots().get(slot))
                .map_or(0, |existing| match existing {
                    None => max,
                    Some(item)
                        if item.same_item_same_components_with_prototype(&rest, self.items()) =>
                    {
                        max.saturating_sub(item.count)
                    }
                    Some(_) => 0,
                });
            let n = rest.count.min(room);
            if n == 0 {
                continue;
            }
            self.journal_block_entity_slot(lp, pos, slot);
            if let Some(cell) = lp
                .common
                .lv
                .world
                .block_entities
                .get_mut(&pos)
                .and_then(|entity| entity.slot_mut(slot))
            {
                match cell {
                    None => {
                        *cell = Some(ItemStack {
                            count: n,
                            ..rest.clone()
                        });
                        set_item = true;
                    }
                    Some(e) => {
                        e.count += n;
                    }
                }
                rest.count -= n;
            }
            if rest.count == 0 {
                break;
            }
        }
        // DispenserBlockEntity.insertItem calls setItem only for an empty slot; an in-place
        // merge is covered by dispenseFrom's normal final setItem on the active slot.
        if set_item && let Some(holder) = holder {
            self.after_holder_changed(lp, holder);
        }
        if rest.count > 0 {
            self.stage_dispensed(lp, pos, facing, rest, true);
        }
    }
    /// `DefaultDispenseItemBehavior.consumeWithRemainder`: the remainder goes
    /// into the dispenser (`insertItem`) or is dropped.
    pub(in crate::game) fn consume_with_remainder(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
        remainder: ItemStack,
    ) -> Option<ItemStack> {
        stack.count -= 1;
        if stack.count == 0 {
            return Some(remainder);
        }
        self.add_to_inventory_or_dispense(lp, pos, facing, remainder);
        Some(stack)
    }
    /// `ItemStack.hurtAndBreak(amount)` without an entity.
    pub fn hurt_and_break(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        amount: u32,
    ) -> Option<ItemStack> {
        self.damage_stack(lp, &stack, amount.min(i32::MAX as u32) as i32, false)
            .0
    }

    // ---- the registry ----

    /// `DispenserBlock.getDispenseMethod(..).dispense(source, stack)`: the replacement
    /// for the slot, or `Break` when the slot must not be written at all.
    pub fn dispense_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<ControlFlow<(), Option<ItemStack>>> {
        let outer = self.server.dispense_source.replace(DispenseSource {
            dim: lp.common.lv.dim(),
            pos,
            holder: lp.common.lv.world.block_entities.identity(pos),
        });
        let scope = DispenseScope { game: self, outer };
        scope.game.dispense_item_from_source(lp, pos, facing, stack)
    }

    pub(in crate::game::server_side) fn dispense_item_from_source(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<ControlFlow<(), Option<ItemStack>>> {
        let mut answer = None;
        let block_hooks_active =
            self.server.serving.is_some() || self.common.options.dedicated.is_some();
        let block_reply_state = if block_hooks_active {
            // The block the dispenser faces has the first say (`dispense_method`), then the
            // item's own part (`dispense_item`); the first answer wins.
            let front = self.block_at(lp, offset(pos, facing));
            let mut inert = false;
            self.native_dispense_method(
                lp,
                lp.common.lv.dim().id(),
                [pos.0, pos.1, pos.2],
                facing,
                front,
                &stack,
                &mut answer,
                &mut inert,
            );
            if inert {
                return Ok(ControlFlow::Break(()));
            }
            if answer.is_none() {
                self.native_dispense_item(
                    lp,
                    lp.common.lv.dim().id(),
                    [pos.0, pos.1, pos.2],
                    facing,
                    &stack,
                    &mut answer,
                );
            }
            Some(front)
        } else {
            None
        };
        if let Some(answer) = answer {
            let (left, event) = match mod_dispensed(answer, self.items()) {
                Ok(dispensed) => dispensed,
                Err(error) => {
                    // The chosen behaviour may have committed effects already. Do not run a
                    // second behaviour on the original stack if its remainder is refused.
                    log::warn!("mod dispense remainder refused at {pos:?}: {error:?}");
                    return Ok(ControlFlow::Break(()));
                }
            };
            if event == FAIL {
                self.native_block_failed_dispense(
                    lp,
                    lp.common.lv.dim().id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                );
            }
            // Feedback follows the behaviour's effects. Event 0 still replaces the slot,
            // but plays neither sound nor smoke.
            if event != 0 {
                self.after_commit(
                    lp,
                    sunrise_gameplay_common::game::transactions::After::DispenserFeedback {
                        pos,
                        facing,
                        event,
                    },
                );
            }
            return Ok(ControlFlow::Continue(left));
        }
        // A refused reply may have stopped dispatch before the disabled block owner.
        if let Some(front) = block_reply_state
            && mod_api::__private::any_mod_disabled()
            && front.try_into_api().is_ok_and(|state| {
                mod_api::__private::block_hook_inert(mod_api::HookId::DispenseMethod, state)
            })
        {
            return Ok(ControlFlow::Break(()));
        }
        let item = stack.item.to_string();
        // A stack able to `shears_harvest` is dispensed as shears are, whatever its item.
        let shears = self.stack_shears(lp, &stack, ability::SHEARS_HARVEST);
        let (left, event) = match item.as_str() {
            _ if shears => self.dispense_shears(lp, pos, facing, stack)?,
            id if sunrise_sim::projectiles::arrow_by_item(id).is_some() => {
                self.dispense_projectile(lp, pos, facing, stack)
            }

            "minecraft:arrow"
            | "minecraft:tipped_arrow"
            | "minecraft:spectral_arrow"
            | "minecraft:egg"
            | "minecraft:blue_egg"
            | "minecraft:brown_egg"
            | "minecraft:snowball"
            | "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:firework_rocket"
            | "minecraft:fire_charge"
            | "minecraft:wind_charge" => self.dispense_projectile(lp, pos, facing, stack),
            "minecraft:armor_stand" => self.dispense_armor_stand(lp, pos, facing, stack),
            "minecraft:chest" => self.dispense_chest(lp, pos, facing, stack),
            "minecraft:lava_bucket"
            | "minecraft:water_bucket"
            | "minecraft:powder_snow_bucket"
            | "minecraft:salmon_bucket"
            | "minecraft:cod_bucket"
            | "minecraft:pufferfish_bucket"
            | "minecraft:tropical_fish_bucket"
            | "minecraft:axolotl_bucket"
            | "minecraft:tadpole_bucket"
            | "minecraft:sulfur_cube_bucket" => {
                self.dispense_filled_bucket(lp, pos, facing, stack)?
            }
            "minecraft:bucket" => self.dispense_empty_bucket(lp, pos, facing, stack)?,
            "minecraft:flint_and_steel" => self.dispense_flint_and_steel(lp, pos, facing, stack)?,
            "minecraft:bone_meal" => self.dispense_bone_meal(lp, pos, facing, stack)?,
            "minecraft:tnt" => self.dispense_tnt(lp, pos, facing, stack),
            "minecraft:wither_skeleton_skull" => {
                self.dispense_wither_skull(lp, pos, facing, stack)?
            }
            "minecraft:carved_pumpkin" => self.dispense_carved_pumpkin(lp, pos, facing, stack)?,
            "minecraft:glass_bottle" => self.dispense_glass_bottle(lp, pos, facing, stack)?,
            "minecraft:glowstone" => self.dispense_glowstone(lp, pos, facing, stack)?,
            "minecraft:brush" => self.dispense_brush(lp, pos, facing, stack),
            "minecraft:honeycomb" => self.dispense_honeycomb(lp, pos, facing, stack)?,
            "minecraft:potion" => self.dispense_potion(lp, pos, facing, stack)?,
            _ if item.ends_with("shulker_box") => {
                self.dispense_shulker_box(lp, pos, facing, stack)?
            }
            _ if self.dispenses_as_filled_bucket(&item) => {
                self.dispense_filled_bucket(lp, pos, facing, stack)?
            }
            _ if sunrise_gameplay_common::game::boats_common::any_boat_wood(&item).is_some() => {
                self.dispense_boat(lp, pos, facing, stack)
            }
            _ if super::minecarts::CartKind::from_id(&item).is_some() => {
                self.dispense_minecart(lp, pos, facing, stack)
            }
            _ => self.dispense_default_method(lp, pos, facing, stack)?,
        };
        if event == FAIL {
            self.native_block_failed_dispense(
                lp,
                lp.common.lv.dim().id(),
                [pos.0, pos.1, pos.2],
                &item,
            );
        }
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::DispenserFeedback {
                pos,
                facing,
                event,
            },
        );
        Ok(ControlFlow::Continue(left))
    }
    /// `DispenserBlock.getDefaultDispenseMethod`: equipment, spawn eggs, or a drop.
    pub fn dispense_default_method(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        // `ItemStack.has(DataComponents.EQUIPPABLE)`: the stack's own, a removed one included.
        if equippable(self.items(), &stack).is_some() {
            let mut stack = stack;
            if self.dispense_equipment(lp, pos, facing, &mut stack) {
                return Ok((Some(stack).filter(|s| s.count > 0), CLICK));
            }
            return Ok((self.default_execute(lp, pos, facing, stack), CLICK));
        }
        let swallowable = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:sulfur_cube_swallowable")
            .is_some_and(|t| t.contains(&*stack.item));
        if swallowable {
            let front = offset(pos, facing);
            if self.sulfur_cube_swallow(lp, front, &stack) {
                return Ok((shrink(stack), CLICK));
            }
            return Ok((self.default_execute(lp, pos, facing, stack), CLICK));
        }
        if self.is_spawn_egg(&stack) {
            return self.dispense_spawn_egg(lp, pos, facing, stack);
        }
        Ok((self.default_execute(lp, pos, facing, stack), CLICK))
    }

    // ---- entities ----

    /// Entities whose box overlaps the block at `p`, in `getEntitiesOfClass`
    /// order ([`section_order`]): players are entities of the level like any
    /// other, so they sort with the mobs and stands.
    pub(in crate::game) fn targets_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: Pos,
    ) -> Vec<Target> {
        let block = block_box(p);
        let key = |at: Vec3, id: u32| (section_order(at), id);
        let view = lp.common.lv.store.view();
        let mut found: Vec<(_, Target)> = view
            .iter_bases()
            .filter(|(_, base)| !base.is_removed())
            .filter_map(|(at, base)| {
                let target = if lp.common.lv.bodies.mobs.contains(at) {
                    Target::Mob(at)
                } else if lp.common.lv.bodies.armor_stands.contains(at) {
                    Target::Stand(at)
                } else {
                    return None;
                };
                view.bounds(at)
                    .is_some_and(|b| overlaps(b, block))
                    .then(|| (key(base.position(), base.id.get()), target))
            })
            .collect();
        // `ServerLevel.getEntities`: every player placed in this level, the
        // integrated owner included (a server has no player of its own), its
        // client loaded or not (it joins the level at placeNewPlayer/respawn).
        if let Some(host) = &self.server.lan {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            found.extend(
                (host.hub.guests.iter())
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                    .filter(|g| {
                        host.hub.here(lp.lv.hub_level(), g) && !g.body.death.dead && !g.spectator()
                    })
                    .filter(|g| overlaps(g.bounds(), block))
                    .map(|g| {
                        let at = g.position();
                        (
                            key(Vec3::new(at[0], at[1], at[2]), g.entity_id as u32),
                            Target::Guest(g.conn),
                        )
                    }),
            );
        }
        if let Some(v) = self.player_view(lp)
            && v.alive
            && !self.common.spectator(&lp.common)
            && overlaps(v.bounds, block)
        {
            // The local player joins before the chunks around it load their
            // entities (prepareLevels loads only saved tickets): the lowest id,
            // 0 as `own_entity_id` has it.
            found.push((key(v.position, 0), Target::Player));
        }
        found.sort_by_key(|(k, _)| *k);
        found.into_iter().map(|(_, t)| t).collect()
    }
    /// `EntityType.getYOffset(level, pos, false, box)`: [`Self::drop_offset_from`] without
    /// `movedUp`.
    pub(in crate::game::server_side) fn drop_offset(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        width: f64,
        height: f64,
        p: Pos,
    ) -> f64 {
        self.drop_offset_from(lp, width, height, p, false)
    }
    /// `EntityType.getYOffset(level, pos, movedUp, box)`: the entity box set on
    /// top of the block (`setPos(x + 0.5, y + 1, z + 0.5)`) falls one block
    /// against the collision shapes overlapping that block, or, `moved_up`, two
    /// blocks against those of the block and the one under it.
    pub(in crate::game::server_side) fn drop_offset_from(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        width: f64,
        height: f64,
        p: Pos,
        moved_up: bool,
    ) -> f64 {
        use sunrise_world::{
            block_collision_scan::BlockCollisionScan, collision_context::CollisionContext,
        };
        let h = width / 2.0;
        let (x, z) = (f64::from(p.0) + 0.5, f64::from(p.2) + 0.5);
        let y = f64::from(p.1) + 1.0;
        let entity = Aabb::new(
            Vec3::new(x - h, y, z - h),
            Vec3::new(x + h, y + height, z + h),
        );
        let cell = Aabb::new(
            Vec3::new(
                f64::from(p.0),
                f64::from(p.1) - if moved_up { 1.0 } else { 0.0 },
                f64::from(p.2),
            ),
            Vec3::new(
                f64::from(p.0) + 1.0,
                f64::from(p.1) + 1.0,
                f64::from(p.2) + 1.0,
            ),
        );
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        let mut amount = if moved_up { -2.0 } else { -1.0 };
        // Level.getCollisions(null, aabb): CollisionContext.empty().
        if let Ok(scan) = BlockCollisionScan::new(
            &mut scene,
            CollisionContext::empty(false),
            cell,
            false,
            1_000_000,
        ) {
            for hit in scan.flatten() {
                amount = hit
                    .shape
                    .collide(sunrise_core::geometry::Axis::Y, entity, amount);
            }
        }
        1.0 + amount
    }
    /// `EntityType.spawn(.., pos, reason, tryMoveDown, false)` for a mob.
    pub fn spawn_mob_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        p: Pos,
        try_move_down: bool,
    ) -> Option<u32> {
        let name = if kind.contains(':') {
            kind.to_owned()
        } else {
            format!("minecraft:{kind}")
        };
        // Ender Dragons are simulated separately from `Mob` and therefore do
        // not have a mob-type registry entry for the generic dispenser path.
        if name == "minecraft:ender_dragon" {
            // `EntityType.getYOffset` uses the created entity's full 16 by 8
            // bounding box when the dispenser asks to move it down.
            let y_off = if try_move_down {
                self.drop_offset(lp, 16.0, 8.0, p)
            } else {
                0.0
            };
            let at = [
                f64::from(p.0) + 0.5,
                f64::from(p.1) + y_off,
                f64::from(p.2) + 0.5,
            ];
            return self.spawn_dragon_spawned(
                lp,
                at,
                sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                    sunrise_sim::mobs::spawn_rules::Reason::Dispenser,
                ),
            );
        }
        let t = self.common.res.mob_types().get(&name)?.clone();
        let y_off = if try_move_down {
            self.drop_offset(lp, t.width, t.height, p)
        } else {
            0.0
        };
        let at = [
            f64::from(p.0) + 0.5,
            f64::from(p.1) + y_off,
            f64::from(p.2) + 0.5,
        ];
        let mob = self.create_mob_reason(
            lp,
            &name,
            at,
            true,
            sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                sunrise_sim::mobs::spawn_rules::Reason::Dispenser,
            ),
            None,
        )?;
        Some(self.insert_spawned_mob(lp, mob)?.id)
    }
    /// `addFreshEntityWithPassengers` for a placed mob: its whole ride tree from the root vehicle (a baby zombie's chicken is created in `finalizeSpawn`), once its configuration is done.
    fn lan_add_placed_mob(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        if self.server.lan.is_none() {
            return;
        }
        let Some(placed) = mob_key_of(lp, id) else {
            return;
        };
        let riding = lp.common.lv.store.riding();
        let root = riding.root_of(ServerOccupant::Entity(placed));
        let keys: Vec<EntityKey> = std::iter::once(root)
            .chain(riding.all_passengers_preorder(root))
            .filter_map(|o| match o {
                ServerOccupant::Entity(key) => Some(key),
                ServerOccupant::Player(_) => None,
            })
            .collect();
        self.lan_add_joined_batch(lp, &keys);
    }
    /// `Player.setItemSlot` of a dispensed piece for the player in place:
    /// `onEquipItem` plays the sound and the event; the modifiers follow.
    pub(in crate::game) fn put_on_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: Slot,
        one: &ItemStack,
    ) {
        let name = match slot.armor_index() {
            Some(i) => {
                lp.common.pl.armor[i] = Some(one.clone());
                ["head", "chest", "legs", "feet"][i]
            }
            None => {
                lp.common.pl.offhand = Some(one.clone());
                "offhand"
            }
        };
        self.player_equipped(lp, name, Some(one));
        self.apply_equipment(lp);
    }
    /// After `EntityType.spawn` / `MobBucketItem.spawn`: `mob.playAmbientSound()`.
    pub(in crate::game::server_side) fn mob_ambient(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Result<()> {
        if self.dragon_spawn_ambient(lp, id) {
            return Ok(());
        }
        let Some(key) = mob_key_of(lp, id) else {
            return Ok(());
        };
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return Ok(());
        };
        let Some(synced) = lend_mob_synced(&lp.common.lv.store, key) else {
            return Ok(());
        };
        let Some(mut mob) = lp.common.lv.bodies.mobs.remove(key) else {
            return Ok(());
        };
        let mut events = Vec::new();
        {
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let w = mob_at.mob_world_base(&[]);
            sunrise_sim::mobs::ai::ambient_sound(&mut mob, &base, synced.read(), &w, &mut events);
        }
        lp.common.lv.bodies.mobs.insert(key, mob);
        self.handle_mob_events(lp, events)
    }
    /// A mob a bucket emptied (`MobBucketItem.spawn`): the bucket's components
    /// and entity data (`loadFromBucketTag`), then `setFromBucket(true)`, which
    /// `requiresCustomPersistence` reads, then it calls out. Only the bucket's
    /// data can make it persistent, not the spawn: `spawn_mob_at` creates a
    /// persistent mob. A tadpole's setter does nothing: its `fromBucket` is
    /// always true.
    pub fn mob_placed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        stack: &ItemStack,
    ) -> Result<()> {
        let variants = world_variants!(self);
        let key = mob_key_of(lp, id);
        let lv = &mut lp.common.lv;
        let mut written = None;
        if let Some(key) = key
            && let (Some(m), Some(mut base), Some(mut synced)) = (
                lv.bodies.mobs.get_mut(key),
                lv.store.base(key).copied(),
                lend_mob_synced(&lv.store, key),
            )
        {
            m.persistent = false;
            sunrise_sim::entity_nbt::apply_item_components(m, &mut base, &mut synced, stack);
            sunrise_sim::entity_nbt::apply_item_variant_components(m, &mut synced, stack, variants);
            match m.species() {
                Species::Cod
                | Species::Salmon
                | Species::Pufferfish
                | Species::TropicalFish
                | Species::Axolotl => {
                    if let Some(species) = synced.species_mut() {
                        species.set_from_bucket(true);
                    }
                }
                Species::SulfurCube => {
                    // SulfurCube.loadFromBucketTag: its own lowercase keys, 0
                    // and false when absent, whatever `Age` the data holds.
                    let data = stack
                        .data()
                        .and_then(|c| c.other("minecraft:bucket_entity_data"));
                    let age = data.and_then(|d| sunrise_sim::save::number(d.get("age")));
                    m.extra.age = age.unwrap_or(0) as i32;
                    synced.set_age_locked(
                        data.is_some_and(|d| sunrise_sim::entity_nbt::flag(d, "age_locked")),
                    );
                    m.extra.scratch[3] = 1;
                }
                _ => {}
            }
            written = Some((key, base, synced));
        }
        if let Some((key, base, synced)) = written {
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        }
        self.lan_add_placed_mob(lp, id);
        self.mob_ambient(lp, id)
    }
    /// `SpawnEggItemBehavior.execute`: spawn the type selected by the stack's entity data.
    pub(in crate::game::server_side) fn dispense_spawn_egg(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let items = self.common.res.shared_items();
        let Some(data) = sunrise_sim::block_entity_item::item_entity_data(&stack, &items) else {
            // Without effective ENTITY_DATA, DispenserBlock selects the ordinary drop.
            return Ok((self.default_execute(lp, pos, facing, stack), CLICK));
        };
        if !self.common.spawn_egg_allowed(&data.kind) {
            return Ok((Some(stack), CLICK));
        }
        let front = offset(pos, facing);
        let Some(id) = self.spawn_mob_at(lp, &data.kind, front, facing != Direction::Up) else {
            return Ok((Some(stack), CLICK));
        };
        // EntityType.create: `finalizeSpawn` first, the egg's components after.
        let variants = world_variants!(self);
        let key = mob_key_of(lp, id);
        let lv = &mut lp.common.lv;
        let mut written = None;
        if let Some(key) = key
            && let (Some(m), Some(mut base), Some(mut synced)) = (
                lv.bodies.mobs.get_mut(key),
                lv.store.base(key).copied(),
                lend_mob_synced(&lv.store, key),
            )
        {
            // SpawnEggItemBehavior's `EntityType.spawn` never calls
            // `setPersistenceRequired`, as a spawn egg used by hand doesn't;
            // only the elder guardian's and copper golem's constructors do.
            m.persistent = matches!(m.species(), Species::ElderGuardian | Species::CopperGolem);
            sunrise_sim::entity_nbt::apply_item_components(m, &mut base, &mut synced, &stack);
            sunrise_sim::entity_nbt::apply_item_variant_components(
                m,
                &mut synced,
                &stack,
                variants,
            );
            written = Some((key, base, synced));
        }
        if let Some((key, base, synced)) = written {
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        }
        // EntityType.updateCustomEntityTag: a configured egg
        // (`/give @s pig_spawn_egg[minecraft:entity_data={…}]`) spawns the mob
        // it describes from a dispenser too, not only from a player's hand.
        self.apply_spawn_egg_entity_data(lp, id, &data);
        self.lan_add_placed_mob(lp, id);
        self.mob_ambient(lp, id)?;
        // SpawnEggItemBehavior: the entity was placed by the dispenser.
        self.post_block_game_event(
            lp,
            "minecraft:entity_place",
            [pos.0, pos.1, pos.2],
            None,
            None,
        );
        Ok((shrink(stack), CLICK))
    }

    // ---- ProjectileDispenseBehavior ----

    pub(in crate::game::server_side) fn dispense_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let item = stack.item.to_string();
        let s = step(facing);
        let dir = [f64::from(s[0]), f64::from(s[1]), f64::from(s[2])];
        // ProjectileItem.DispenseConfig per item: position, uncertainty, power, event.
        let (at, uncertainty, power, event) = match item.as_str() {
            "minecraft:firework_rocket" => (
                Self::dispense_position(pos, facing, 0.500_009_999_999_747_4, [0.0; 3]),
                1.0,
                0.5,
                1004,
            ),
            "minecraft:fire_charge" => (
                Self::dispense_position(pos, facing, 1.0, [0.0; 3]),
                6.666_666_5,
                1.0,
                1018,
            ),
            "minecraft:wind_charge" => (
                Self::dispense_position(pos, facing, 1.0, [0.0; 3]),
                6.666_666_5,
                1.0,
                1051,
            ),
            "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion" => (
                Self::dispense_position(pos, facing, 0.7, [0.0, 0.1, 0.0]),
                3.0,
                1.375,
                LAUNCH,
            ),
            _ => (
                Self::dispense_position(pos, facing, 0.7, [0.0, 0.1, 0.0]),
                6.0,
                1.1,
                LAUNCH,
            ),
        };
        self.shoot_projectile_item(lp, at, dir, &stack, power, uncertainty);
        (shrink(stack), event)
    }

    /// `ProjectileItem.asProjectile` and `Projectile.spawnProjectileUsingShoot`:
    /// one of `stack` fired from `at` along `dir`.
    pub fn shoot_projectile_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        dir: [f64; 3],
        stack: &ItemStack,
        power: f32,
        uncertainty: f32,
    ) {
        let item = stack.item.to_string();
        let one = ItemStack {
            count: 1,
            ..stack.clone()
        };
        // A rocket makes its own random in `launch_angled_rocket`: the constructor's draws
        // and then the shot's spread come from that one.
        if item == "minecraft:firework_rocket" {
            self.launch_angled_rocket(lp, at, &one, None, |own| {
                let mut shot = Projectile::new(ProjectileKind::Snowball, at, None);
                let mut velocity = Vec3::ZERO;
                shot.shoot(&mut velocity, own, dir, power, uncertainty);
                velocity
            });
            return;
        }
        // Projectile.shoot spreads the shot with the projectile's own random.
        match item.as_str() {
            "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion" => {
                let mut shot =
                    crate::game::server_side::potions_server::thrown_projectile(one, at, false);
                let mut own = sunrise_sim::save::Constructed::fresh();
                let mut velocity = Vec3::ZERO;
                shot.shoot(&mut velocity, &mut own.random, dir, power, uncertainty);
                self.add_fresh_projectile(lp, shot, velocity, own);
            }
            _ => {
                let kind = match item.as_str() {
                    "minecraft:arrow" => ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    "minecraft:spectral_arrow" => ProjectileKind::SpectralArrow {
                        base_damage: 2.0,
                        critical: false,
                    },
                    "minecraft:tipped_arrow" => ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: tipped_effect(stack),
                    },
                    id if sunrise_sim::projectiles::arrow_by_item(id).is_some() => {
                        ProjectileKind::Arrow {
                            base_damage: sunrise_sim::projectiles::ARROW_BASE_DAMAGE,
                            critical: false,
                            effect: tipped_effect(stack),
                        }
                    }
                    "minecraft:fire_charge" | "minecraft:wind_charge" => {
                        // asProjectile aims with the level's random first; the
                        // shot along the facing then replaces that motion.
                        let r = lp.common.lv.world.random.get_mut();
                        let _ = (
                            r.triangle(dir[0], 0.114_85),
                            r.triangle(dir[1], 0.114_85),
                            r.triangle(dir[2], 0.114_85),
                        );
                        if item == "minecraft:wind_charge" {
                            ProjectileKind::WindCharge
                        } else {
                            ProjectileKind::SmallFireball
                        }
                    }
                    "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => {
                        ProjectileKind::Egg
                    }
                    _ => ProjectileKind::Snowball,
                };
                let mut shot = Projectile::new(kind, at, None);
                shot.set_egg_item(&one);
                // ArrowItem/SpectralArrowItem.asProjectile: dispensed arrows
                // may be picked up.
                shot.set_arrow_item(&one);
                if let Some(a) = shot.arrow.as_mut() {
                    a.pickup = sunrise_sim::entities::arrows::Pickup::Allowed;
                }
                let mut own = sunrise_sim::save::Constructed::fresh();
                let mut velocity = Vec3::ZERO;
                shot.shoot(&mut velocity, &mut own.random, dir, power, uncertainty);
                self.spawn_projectile(lp, shot, velocity, own, &one);
            }
        }
    }

    // ---- entities placed by items ----

    pub(in crate::game::server_side) fn dispense_armor_stand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let front = offset(pos, facing);
        let foot = Vec3::new(
            f64::from(front.0) + 0.5,
            f64::from(front.1),
            f64::from(front.2) + 0.5,
        );
        // EntityType.create rolls a yaw from the level random before the stack config turns it.
        let _ = lp.common.lv.world.random.get_mut().next_float();
        self.install_dispensed_stand_before_stack_config(lp, front, foot, facing, &stack);
        (shrink(stack), CLICK)
    }

    #[inline(always)]
    fn install_dispensed_stand_before_stack_config(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        front: Pos,
        foot: Vec3,
        facing: Direction,
        stack: &ItemStack,
    ) {
        let id = self.take_entity_id();
        let entity_id = EntityId::new(id).expect("take_entity_id mints non-zero ids");
        let yaw = y_rot(facing);
        let (stand, uuid, random) = sunrise_sim::entities::ArmorStand::new_with_uuid(foot, yaw);
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::ARMOR_STAND,
            uuid,
            foot,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        lp.common
            .lv
            .world
            .modified
            .insert((front.0 >> 4, front.2 >> 4));
        let key = self.admit_new_armor_stand(lp, base, ColdBase::with_random(random), stand);
        // EntityType.appendDefaultStackConfig: the dispenser's yaw first, then
        // the item's createDefaultStackConfig with no user.
        self.apply_item_stack_config(
            lp,
            super::commands::Target::Stand(id),
            "minecraft:armor_stand",
            stack,
            false,
        );
        self.lan_add_joined(lp, key);
    }
    /// A tame donkey, mule or llama in front without a chest gets it.
    pub(in crate::game::server_side) fn dispense_chest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let front = offset(pos, facing);
        for target in self.targets_at(lp, front) {
            let Target::Mob(key) = target else { continue };
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            if sunrise_sim::mobs::equine::is_chested(m.species())
                && synced.alive()
                && m.extra.tame
                && synced
                    .species()
                    .and_then(|species| species.chested())
                    .is_some_and(|chested| !chested)
            {
                self.with_mob_synced(lp, key, |w| {
                    if let Some(species) = w.species_mut() {
                        species.set_chested(true);
                    }
                });
                set_success("chest", true);
                return (shrink(stack), CLICK);
            }
        }
        (
            self.default_execute(lp, pos, facing, stack),
            optional_event("chest"),
        )
    }
    /// `BoatDispenseItemBehavior`.
    pub(in crate::game::server_side) fn dispense_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let Some((wood, chest)) = sunrise_gameplay_common::game::boats_common::registered_boat_item(
            &stack.item,
            self.common.res.items(),
        ) else {
            return (
                self.dispense_default_in_level(lp, pos, facing, stack),
                CLICK,
            );
        };
        let front = offset(pos, facing);
        let s = step(facing);
        let c = Self::center(pos);
        // Boat width 1.375.
        let outside = 0.5625 + 1.375 / 2.0;
        let (x, y, z) = (
            c[0] + f64::from(s[0]) * outside,
            c[1] + f64::from(s[1]) * f64::from(1.125f32),
            c[2] + f64::from(s[2]) * outside,
        );
        let below = (front.0, front.1 - 1, front.2);
        let y_offset = if self.water_at(lp, front) {
            1.0
        } else if self.common.res.facts().is_air(self.block_at(lp, front))
            && self.water_at(lp, below)
        {
            0.0
        } else {
            return (
                self.dispense_default_in_level(lp, pos, facing, stack),
                CLICK,
            );
        };
        let at = Vec3::new(x, y + y_offset, z);
        let mut boat =
            sunrise_gameplay_common::game::boats_common::Boat::new(wood.into(), at, y_rot(facing));
        if chest {
            boat = boat.with_chest();
        }
        let id = self.take_entity_id();
        let entity_id = EntityId::new(id).expect("take_entity_id mints non-zero ids");
        let uuid = self.mob_uuid(lp, id);
        let (kind, yaw) = (boat.entity_type(), boat.yaw);
        let mut base = EntityBase::new(entity_id, boat.kind(), uuid, at, DEFAULT_MAX_AIR);
        base.yaw = yaw;
        lp.common
            .lv
            .world
            .modified
            .insert((front.0 >> 4, front.2 >> 4));
        let key = self.admit_new_boat(lp, base, ColdBase::new(), boat);
        // BoatDispenseItemBehavior: createDefaultStackConfig with no user,
        // then setYRot(direction.toYRot()).
        self.apply_item_stack_config(lp, super::commands::Target::Boat(id), &kind, &stack, false);
        self.set_boat_yaw(lp, id, yaw);
        self.lan_add_joined(lp, key);
        if self.server.serving.is_some() || self.common.options.dedicated.is_some() {
            self.native_vehicle_create(lp, &kind, [at.x, at.y, at.z]);
        }
        (shrink(stack), CLICK)
    }
    /// `MinecartDispenseItemBehavior`.
    pub(in crate::game::server_side) fn dispense_minecart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let Some(kind) = super::minecarts::CartKind::from_id(&stack.item) else {
            return (
                self.dispense_default_in_level(lp, pos, facing, stack),
                CLICK,
            );
        };
        let s = step(facing);
        let c = Self::center(pos);
        let (x, base_y, z) = (
            c[0] + f64::from(s[0]) * 1.125,
            c[1].floor() + f64::from(s[1]),
            c[2] + f64::from(s[2]) * 1.125,
        );
        let front = offset(pos, facing);
        let y_offset = if let Some(rail) = self.rail(lp, None, front.0, front.1, front.2) {
            if rail.shape.is_slope() { 0.6 } else { 0.1 }
        } else {
            if !self.common.res.facts().is_air(self.block_at(lp, front)) {
                return (
                    self.dispense_default_in_level(lp, pos, facing, stack),
                    CLICK,
                );
            }
            let below = (front.0, front.1 - 1, front.2);
            let Some(rail) = self.rail(lp, None, below.0, below.1, below.2) else {
                return (
                    self.dispense_default_in_level(lp, pos, facing, stack),
                    CLICK,
                );
            };
            if facing != Direction::Down && rail.shape.is_slope() {
                -0.4
            } else {
                -0.9
            }
        };
        let at = Vec3::new(x, base_y + y_offset, z);
        let id = self.take_entity_id();
        let base = EntityBase::new(
            EntityId::new(id).expect("take_entity_id mints non-zero ids"),
            sunrise_gameplay_common::game::minecarts::cart_key(kind),
            sunrise_sim::save::random_uuid(),
            at,
            DEFAULT_MAX_AIR,
        );
        let cold = ColdBase::with_random(sunrise_core::random::EntityRandom::own(
            sunrise_level::random_source::entity(),
        ));
        lp.common
            .lv
            .world
            .modified
            .insert((front.0 >> 4, front.2 >> 4));
        let key = self.admit_new_cart(lp, base, cold, super::minecarts::Minecart::new(kind, at));
        // AbstractMinecart.createMinecart: createDefaultStackConfig with no user.
        self.apply_item_stack_config(
            lp,
            super::commands::Target::Cart(id),
            kind.id(),
            &stack,
            false,
        );
        self.lan_add_joined(lp, key);
        if self.server.serving.is_some() || self.common.options.dedicated.is_some() {
            self.native_vehicle_create(lp, kind.id(), [at.x, at.y, at.z]);
        }
        (shrink(stack), CLICK)
    }

    // ---- buckets ----

    /// The empty bucket: `BucketPickup.pickupBlock`.
    pub(in crate::game::server_side) fn dispense_empty_bucket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = Self::pos_of(offset(pos, facing));
        let picked = self.with_level(lp, |b, level, ticks| {
            b.bucket_pickup(level, ticks, target, false)
        });
        self.server_process_level_events(lp)?;
        match picked {
            Some(filled) => {
                self.post_block_game_event(
                    lp,
                    "minecraft:fluid_pickup",
                    [target.x, target.y, target.z],
                    None,
                    None,
                );
                let filled = ItemStack::new(filled, 1);
                Ok((
                    self.consume_with_remainder(lp, pos, facing, stack, filled),
                    CLICK,
                ))
            }
            None => Ok((self.default_execute(lp, pos, facing, stack), CLICK)),
        }
    }

    // ---- fire, bone meal and TNT ----

    pub(in crate::game::server_side) fn dispense_flint_and_steel(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let target_pos = Self::pos_of(target);
        let name = self.dispenser_block_name(lp, target);
        let mut success = true;
        // tryIgniteExplosiveEntities: the first sulfur cube that can explode is primed.
        let cube = self
            .targets_at(lp, target)
            .into_iter()
            .find_map(|t| match t {
                Target::Mob(key) => {
                    let m = lp.common.lv.bodies.mobs.get(key)?;
                    let synced = mob_synced_ref(&lp.common.lv.store, key)?;
                    (m.species() == Species::SulfurCube
                        && synced.alive()
                        && !sulfur_cube::primed(m)
                        && sulfur_cube::archetype(m).is_some_and(|a| a.explosion.is_some()))
                    .then_some(key)
                }
                _ => None,
            });
        if let Some(key) = cube {
            // primeTime(false): the fuse is lit only while TNT explodes; the
            // ignition counts either way.
            let lv = &mut lp.common.lv;
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
                && let (Some(m), Some(mut base), Some(synced)) = (
                    lv.bodies.mobs.get_mut(key),
                    lv.store.base(key).copied(),
                    mob_synced_ref(&lv.store, key),
                )
                && sulfur_cube::prime(m, &mut base, synced, false)
            {
                // primeTime's sound and PRIME_FUSE, which the priming queued.
                let events = std::mem::take(&mut m.outbox);
                self.commit_base(lp, key, &base);
                self.handle_mob_events(lp, events)?;
            }
            return Ok((self.hurt_and_break(lp, stack, 1), CLICK));
        }
        // getToolModifiedState(FIRESTARTER_LIGHT) on a hit at the target's centre, from the
        // dispenser's side, with no player, asked only where no fire can be placed.
        let hit = super::Hit {
            pos: [target.0, target.1, target.2],
            face: facing.opposite().normal(),
            point: [
                f64::from(target.0) + 0.5,
                f64::from(target.1) + 0.5,
                f64::from(target.2) + 0.5,
            ],
            inside: false,
        };
        if self.with_level(lp, |b, level, ticks| {
            b.fire_can_be_placed_at(level, ticks, target_pos, facing)
        }) {
            if !self.native_block_ignite_allowed(lp, target_pos, "flint_and_steel") {
                return Ok((Some(stack), CLICK));
            }
            let fire = self.with_level(lp, |b, level, ticks| {
                b.fire_state_for(level, ticks, target_pos)
            });
            self.level_set(lp, [target.0, target.1, target.2], fire)?;
            self.post_block_game_event(
                lp,
                "minecraft:block_place",
                [target.0, target.1, target.2],
                None,
                None,
            );
        } else if let Some(lit) = self.fire_starter_lit(lp, &hit, &stack, false)? {
            self.level_set(lp, [target.0, target.1, target.2], lit)?;
            self.post_block_game_event(
                lp,
                "minecraft:block_change",
                [target.0, target.1, target.2],
                None,
                None,
            );
        } else if &*name == "minecraft:tnt" {
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
                && self.tnt_prime_allowed(lp, target_pos)
            {
                self.spawn_primed_tnt(lp, target_pos, false, None, None);
                self.with_level(lp, |b, level, ticks| {
                    b.remove_block(level, ticks, target_pos, false)
                });
                self.server_process_level_events(lp)?;
            } else {
                success = false;
            }
        }
        let event = if success { CLICK } else { FAIL };
        if success {
            return Ok((self.hurt_and_break(lp, stack, 1), event));
        }
        Ok((Some(stack), event))
    }
    pub(in crate::game::server_side) fn dispense_bone_meal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let target_pos = Self::pos_of(target);
        let ask = self.bonemeal(lp, target_pos, false, &mut stack);
        let grown = self.with_level(lp, |b, level, ticks| {
            ask.crop
                .unwrap_or_else(|| b.grow_crop(level, ticks, target_pos, ask.check))
                || b.grow_water_plant(level, ticks, target_pos, None)
        });
        if grown {
            lp.common
                .lv
                .level_events
                .push(sunrise_world::level::LevelEvent::LevelEvent {
                    id: 1505,
                    pos: target_pos,
                    data: 15,
                    source: None,
                });
        }
        self.server_process_level_events(lp)?;
        // A canceled `BonemealEvent` that succeeded uses none of the meal.
        let left = if grown && ask.crop != Some(true) {
            shrink(stack)
        } else {
            (stack.count > 0).then_some(stack)
        };
        Ok((left, if grown { CLICK } else { FAIL }))
    }

    // ---- blocks placed by dispensers ----

    pub(in crate::game::server_side) fn dispense_wither_skull(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let free = self.common.res.facts().is_air(self.block_at(lp, target))
            && target.1 >= lp.common.lv.world.bottom_y() + 2
            && self.common.ui.difficulty != 0
            && self.can_build_wither(lp, target);
        if free {
            let rotation = match facing {
                Direction::Up | Direction::Down => 0,
                other => {
                    // RotationSegment.convertToSegment: the 2D data value * 4.
                    (match other {
                        Direction::South => 0,
                        Direction::West => 1,
                        Direction::North => 2,
                        _ => 3,
                    }) * 4
                }
            };
            let skull = self
                .common
                .pack
                .assets
                .registry
                .default_state("minecraft:wither_skeleton_skull")
                .and_then(|s| {
                    self.common
                        .with_props(s, &[("rotation", &rotation.to_string())])
                });
            if let Some(skull) = skull {
                self.level_set(lp, [target.0, target.1, target.2], skull)?;
                if let Some(entity) = BlockEntity::for_block("minecraft:wither_skeleton_skull") {
                    lp.common.lv.world.block_entities.insert(target, entity);
                }
                self.post_block_game_event(
                    lp,
                    "minecraft:block_place",
                    [target.0, target.1, target.2],
                    None,
                    None,
                );
                self.check_wither_spawn(lp, [target.0, target.1, target.2])?;
                return Ok((shrink(stack), CLICK));
            }
        }
        let mut stack = stack;
        let equipped = self.dispense_equipment(lp, pos, facing, &mut stack);
        Ok((
            Some(stack).filter(|s| s.count > 0),
            if equipped { CLICK } else { FAIL },
        ))
    }
    /// `WitherSkullBlock.getOrCreateWitherBase().find(level, pos)`: a soul
    /// sand T for the skull row, in any orientation.
    pub(in crate::game::server_side) fn can_build_wither(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        head: Pos,
    ) -> bool {
        self.find_wither_pattern(
            lp,
            sunrise_sim::block_pattern::WITHER_BASE,
            [head.0, head.1, head.2],
            lp.common.lv.world.block(head.0, head.1, head.2),
        )
        .is_some()
    }
    pub(in crate::game::server_side) fn dispense_carved_pumpkin(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        if self.common.res.facts().is_air(self.block_at(lp, target))
            && self.can_spawn_golem(lp, [target.0, target.1, target.2])
        {
            if let Some(pumpkin) = self
                .common
                .pack
                .assets
                .registry
                .default_state("minecraft:carved_pumpkin")
            {
                let head = [target.0, target.1, target.2];
                self.set_golem_head(lp, head, pumpkin)?;
                self.post_block_game_event(lp, "minecraft:block_place", head, None, None);
            }
            return Ok((shrink(stack), CLICK));
        }
        let mut stack = stack;
        let equipped = self.dispense_equipment(lp, pos, facing, &mut stack);
        Ok((
            Some(stack).filter(|s| s.count > 0),
            if equipped { CLICK } else { FAIL },
        ))
    }
    /// `ShulkerBoxDispenseBehavior`: place it like a `DirectionalPlaceContext`.
    pub(in crate::game::server_side) fn shulker_box_place_context(
        front: Pos,
        facing: Direction,
        below_empty: bool,
        item: String,
    ) -> PlaceContext {
        let clicked_face = if below_empty { facing } else { Direction::Up };
        PlaceContext {
            clicked_pos: Self::pos_of(front),
            face: clicked_face,
            hit: Vec3::new(
                f64::from(front.0) + 0.5,
                f64::from(front.1),
                f64::from(front.2) + 0.5,
            ),
            inside: false,
            source: PlacementSource::Directional { direction: facing },
            item,
            can_use_game_master_blocks: false,
        }
    }
    /// `ShulkerBoxDispenseBehavior`: place it like a `DirectionalPlaceContext`.
    pub(in crate::game::server_side) fn dispense_shulker_box(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let front = offset(pos, facing);
        let below_empty = self
            .common
            .res
            .facts()
            .is_air(self.block_at(lp, (front.0, front.1 - 1, front.2)));
        let ctx =
            Self::shulker_box_place_context(front, facing, below_empty, stack.item.to_string());
        // DirectionalPlaceContext places at the front block or nowhere. A shulker box is
        // neither a slab nor snow, so `canPlace` always has an answer here.
        if self.with_level(lp, |b, level, ticks| {
            b.directional_can_place(level, ticks, &ctx)
        }) != Ok(true)
        {
            return Ok((Some(stack), FAIL));
        }
        if self.place_item_block(lp, &ctx, false, &stack)?.is_none() {
            self.server_process_level_events(lp)?;
            return Ok((Some(stack), FAIL));
        }
        self.server_process_level_events(lp)?;
        Ok((shrink(stack), CLICK))
    }

    // ---- bottles, glowstone, shears, brush, honeycomb ----

    pub(in crate::game::server_side) fn dispense_glass_bottle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(lp, target);
        let name = self.dispenser_block_name(lp, target);
        let honey = self
            .common
            .prop(state, "honey_level")
            .and_then(|v| v.parse::<i32>().ok());
        if self.in_block_tag("minecraft:beehives", &name)
            && let Some(level) = honey
            && level >= 5
        {
            // releaseBeesAndResetHoneyLevel.
            if let Some(reset) = self.common.with_props(state, &[("honey_level", "0")]) {
                self.level_set(lp, [target.0, target.1, target.2], reset)?;
            }
            self.dispenser_empty_hive(lp, target, state);
            let bottle = ItemStack::new("minecraft:honey_bottle", 1);
            self.post_block_game_event(
                lp,
                "minecraft:fluid_pickup",
                [pos.0, pos.1, pos.2],
                None,
                None,
            );
            return Ok((
                self.consume_with_remainder(lp, pos, facing, stack, bottle),
                CLICK,
            ));
        }
        if self.water_at(lp, target) {
            let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
            self.post_block_game_event(
                lp,
                "minecraft:fluid_pickup",
                [pos.0, pos.1, pos.2],
                None,
                None,
            );
            return Ok((
                self.consume_with_remainder(lp, pos, facing, stack, water),
                CLICK,
            ));
        }
        Ok((self.default_execute(lp, pos, facing, stack), FAIL))
    }
    pub(in crate::game::server_side) fn dispense_shears(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let sheared =
            self.shear_beehive(lp, target, &stack)? || self.shear_entity(lp, target, &stack)?;
        if sheared {
            return Ok((self.hurt_and_break(lp, stack, 1), CLICK));
        }
        Ok((Some(stack), FAIL))
    }
    /// The bees of a hive a dispenser harvested come out (`BEE_RELEASED`:
    /// not at night nor in the rain), through the front of its old state.
    pub(in crate::game) fn dispenser_empty_hive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Pos,
        old: BlockStateId,
    ) {
        let facing = self.common.prop(old, "facing");
        self.empty_hive(
            lp,
            [target.0, target.1, target.2],
            sunrise_sim::beehive::facing_step(facing.as_deref()),
            sunrise_sim::beehive::Release::BeeReleased,
        );
    }
    /// `LootTable.getRandomItems` of `table` in the context of `parent`: the
    /// draws come from `parent`'s server random sequence when it names one (a
    /// nested `loot_table` entry shares its parent's context), else the level's.
    pub(in crate::game) fn sequence_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: &str,
        table: &str,
        held: Option<&ItemStack>,
    ) -> Vec<ItemStack> {
        let Some(level) = level_id_for_loan(self, lp) else {
            log::error!("loot {table}: the level is not loaded");
            return Vec::new();
        };
        let mut scope = match LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level) {
            Ok(scope) => scope,
            Err(error) => {
                log::error!("loot {table}: the level random cannot be lent: {error:?}");
                return Vec::new();
            }
        };
        let rolled = scope.run(|game, lp, loan| {
            let mut operands = loot_operands(game, &*lp)?;
            let items = operands.items;
            let generation = items.loot_generation();
            let Some(id) = Identifier::parse(table)
                .ok()
                .and_then(|id| generation.table_id(&id))
            else {
                return Some(Ok(Vec::new()));
            };
            let sequence = Identifier::parse(parent)
                .ok()
                .and_then(|parent| generation.table_id(&parent))
                .and_then(|parent| generation.table(parent).random_sequence());
            let set = if held.is_some() {
                ParamSet::default().with(LootParam::Tool)
            } else {
                ParamSet::default()
            };
            let facts = LootFacts {
                set,
                origin: None,
                this: None,
                interacting: None,
                target: None,
                attacker: None,
                direct_attacker: None,
                last_damage_player: None,
                damage: None,
                tool: held.map(|held| held as &dyn LootToolAccess),
                tool_extra: held.map(|held| held as &dyn LootAbilityTool),
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                enchantment_active: None,
                container: None,
                luck: 0.0,
            };
            let (reads, mut pool, mut effects, caps) = operands.split();
            let stream: &mut dyn sunrise_world::loot::roll_random::RollRandom = match sequence {
                Some(sequence) => pool.sequence(sequence),
                None => &mut loan.random,
            };
            Some(
                eval::roll_root(
                    generation,
                    id,
                    LootStreams::Given(stream),
                    LootOps {
                        facts: &facts,
                        reads: &reads,
                        items: &caps,
                        dynamic: None,
                        effects: &mut effects,
                    },
                )
                .map(|rolled| rolled.stacks),
            )
        });
        if let Err(fault) = scope.finish() {
            log::error!("loot {table}: the level random was not restored: {fault:?}");
        }
        match rolled {
            Ok(Some(Ok(stacks))) => stacks,
            Ok(Some(Err(error))) => {
                log::error!("loot {table}: {error}");
                Vec::new()
            }
            Ok(None) => {
                log::error!("loot {table}: the world's loot tables are not loaded");
                Vec::new()
            }
            Err(fault) => {
                log::error!("loot {table}: the level random is not lent: {fault:?}");
                Vec::new()
            }
        }
    }
    /// `Entity.spawnAtLocation(level, stack, offset)`: an item at the entity's
    /// feet plus the offset, moving as `new ItemEntity` makes it.
    pub fn spawn_at_location(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        y_offset: f64,
        stack: ItemStack,
    ) -> [f64; 3] {
        self.spawn_item_own(lp, stack, [at.x, at.y + y_offset, at.z], 10)
    }
    /// `MushroomCow.shear`: `player` is who sheared it, none for a dispenser.
    pub(in crate::game) fn shear_mooshroom(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        player: Option<u128>,
        tool: &ItemStack,
    ) {
        let Some(old) = lp.common.lv.bodies.mobs.get(key).cloned() else {
            return;
        };
        let Some((at, old_id)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.position(), base.id.get()))
        else {
            return;
        };
        let height = f64::from(old.height());
        let table = if old.extra.variant == 1 {
            "minecraft:shearing/mooshroom/brown"
        } else {
            "minecraft:shearing/mooshroom/red"
        };
        // shear: level.playSound(null, this, MOOSHROOM_SHEAR, source, 1, 1),
        // PLAYERS for a player's shears and BLOCKS for a dispenser's.
        let source = if player.is_some() {
            SoundSource::Players
        } else {
            SoundSource::Blocks
        };
        let shear = LevelSound::new(
            "minecraft:entity.mooshroom.shear",
            [at.x, at.y, at.z],
            1.0,
            1.0,
        )
        .in_source(source);
        self.play_bound_sound(shear, old_id, None);
        self.convert_to(
            lp,
            key,
            &old,
            "minecraft:cow",
            sunrise_sim::mobs::conversion::Params {
                keep_equipment: false,
                preserve_can_pick_up_loot: false,
            },
            false,
            |game, lp, _| {
                game.mooshroom_shear_puff(lp, [at.x, at.y, at.z], height);
                let mut drops =
                    game.sequence_loot(lp, "minecraft:shearing/mooshroom", table, Some(tool));
                game.native_use_drops(
                    lp,
                    table,
                    [at.x, at.y, at.z],
                    None,
                    Some((old_id, "minecraft:mooshroom")),
                    player,
                    Some(tool),
                    &mut drops,
                );
                for stack in drops {
                    for _ in 0..stack.count {
                        game.spawn_item_own(
                            lp,
                            ItemStack {
                                count: 1,
                                ..stack.clone()
                            },
                            [at.x, at.y + height, at.z],
                            0,
                        );
                    }
                }
            },
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    #[allow(unused_imports)]
    use super::*;
    #[allow(unused_imports)]
    use sunrise_sim::mobs::Mob;

    #[cfg(test)]
    fn mob_keys(lp: &crate::game::server_side::ServerTurn) -> Vec<EntityKey> {
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect()
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_dispenser_keeps_the_egg_if_its_type_cannot_spawn_in_peaceful() {
        use crate::game::server_side::creatures_server::peaceful_fixture;
        use {
            sunrise_gameplay_common::game::execution_role::ExecutionRole,
            sunrise_gameplay_common::game::server_side::commands::peaceful_tests,
        };

        peaceful_fixture::with_types(ExecutionRole::IntegratedServer, |game| {
            game.with_turn(|game, lp| {
                let egg = peaceful_tests::trader_egg();
                let dispense =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        game.dispense_spawn_egg(lp, (4, 64, 4), Direction::Up, egg.clone())
                            .unwrap()
                            .0
                    };
                assert_eq!(dispense(game, lp).unwrap().count, 1);
                assert!(mob_keys(lp).is_empty());
                game.set_difficulty_forced(lp, 2);
                assert!(dispense(game, lp).is_none());
                let mobs = mob_keys(lp);
                assert_eq!(mobs.len(), 1);
                assert_eq!(
                    lp.common.lv.bodies.mobs.get(mobs[0]).unwrap().kind.id,
                    peaceful_tests::TRADER
                );
            });
        });
    }

    /// One scene per dispense, three blocks apart: a dispenser at (5, 64, 2 + 3 row) facing east,
    /// and in front a zombie that picks up loot (id 10 + row) and an armour stand (id 20 + row),
    /// the zombie first. Dispenses `stack` and answers whether the dispenser equipped it, the
    /// zombie's slot that took it, whether the stand took it, and where the two stand.
    pub fn dress(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        row: u32,
        stack: ItemStack,
    ) -> (bool, Option<Slot>, bool, [f64; 3]) {
        use sunrise_core::geometry::Vec3;
        (lp.common.lv.world.chunks)
            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        let kind = game
            .common
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let z = 2 + 3 * row as i32;
        let at = Vec3::new(6.5, 64.0, f64::from(z) + 0.5);
        let mut zombie_base = EntityBase::new(
            EntityId::new(10 + row).unwrap(),
            kind.type_key,
            [0, 0, 0, 10 + row as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        zombie_base.yaw = 0.0;
        let mut zombie = sunrise_sim::mobs::Mob::new(kind, 0.0);
        zombie.extra.pick_up_loot = true;
        let zombie_key = game.admit_new_mob(lp, zombie_base, ColdBase::new(), zombie);
        let (stand, uuid, random) = sunrise_sim::entities::ArmorStand::new_with_uuid(at, 0.0);
        let stand_base = EntityBase::new(
            EntityId::new(20 + row).unwrap(),
            mod_api::__private::entity_types::ARMOR_STAND,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        let stand_key =
            game.admit_new_armor_stand(lp, stand_base, ColdBase::with_random(random), stand);
        let mut stack = stack;
        let done = game.dispense_equipment(lp, (5, 64, z), Direction::East, &mut stack);
        let zombie = lp.common.lv.bodies.mobs.get(zombie_key).unwrap();
        let worn = [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet]
            .into_iter()
            .find(|slot| mob_slot_item(zombie, *slot).is_some());
        let stand = lp.common.lv.bodies.armor_stands.get(stand_key).unwrap();
        (
            done,
            worn,
            stand.equipment.iter().any(Option::is_some),
            [at.x, at.y, at.z],
        )
    }

    #[allow(unused_imports)]
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    #[allow(unused_imports)]
    use sunrise_protocol::packets::configuration::ClientInformation;
    #[allow(unused_imports)]
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

    pub fn dispense_at_guest(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
    ) -> (bool, u32) {
        let mut stack = ItemStack::new(item, 2);
        // The dispenser sits one block over the guest's feet, facing down.
        let done = game.dispense_equipment(lp, (8, 201, 8), Direction::Down, &mut stack);
        (done, stack.count)
    }

    #[cfg(test)]
    /// `SectionPos.asLong` packs z (22 bits) over y (20 bits) under a fixed x,
    /// and the section set is sorted as longs: z -1 packs as 0x3FFFFF << 20,
    /// above z 0's 0; y -1 at z 0 packs as 0xFFFFF, below z 1's 1 << 20.
    #[test]
    fn sections_sort_as_their_packed_keys() {
        use sunrise_core::geometry::Vec3;
        let at = |x: f64, y: f64, z: f64| super::section_order(Vec3::new(x, y, z));
        assert!(at(0.0, 0.0, -1.0) > at(0.0, 0.0, 0.0));
        assert!(at(0.0, -1.0, 0.0) < at(0.0, 0.0, 16.0));
        assert!(at(0.0, -1.0, 0.0) > at(0.0, 0.0, 0.0));
        // x is the outer loop, ascending as a signed coordinate.
        assert!(at(-1.0, 0.0, 0.0) < at(0.0, 0.0, 0.0));
        assert!(at(15.9, 0.0, 0.0) < at(16.0, 0.0, 0.0));
    }

    #[cfg(test)]
    #[test]
    fn shulker_box_dispenser_builds_directional_place_context() {
        use sunrise_core::{geometry::Vec3, position::BlockPos};
        for facing in Direction::ALL {
            let over_air = crate::game::ServerGame::shulker_box_place_context(
                (10, 64, 5),
                facing,
                true,
                "minecraft:shulker_box".into(),
            );
            assert_eq!(over_air.clicked_pos, BlockPos::new(10, 64, 5));
            assert_eq!(over_air.face, facing);
            assert_eq!(over_air.hit, Vec3::new(10.5, 64.0, 5.5));
            assert!(!over_air.inside);
            assert_eq!(
                over_air.source,
                super::PlacementSource::Directional { direction: facing }
            );
            assert_eq!(over_air.item, "minecraft:shulker_box");
            assert!(!over_air.can_use_game_master_blocks);

            let over_solid = crate::game::ServerGame::shulker_box_place_context(
                (10, 64, 5),
                facing,
                false,
                "minecraft:shulker_box".into(),
            );
            assert_eq!(over_solid.face, Direction::Up);
            assert_eq!(
                over_solid.source,
                super::PlacementSource::Directional { direction: facing }
            );
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The brush behaviour: the first armadillo in front that `brushOffScute`s.
    pub(in crate::game::server_side) fn dispense_brush(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        let target = offset(pos, facing);
        let armadillos: Vec<EntityKey> = self
            .targets_at(lp, target)
            .into_iter()
            .filter_map(|t| match t {
                Target::Mob(key)
                    if lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .is_some_and(|m| m.species() == Species::Armadillo) =>
                {
                    Some(key)
                }
                _ => None,
            })
            .collect();
        for key in armadillos {
            if lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_none_or(|m| m.is_baby())
            {
                continue;
            }
            let (Some(at), Some(mob_id)) = (key_position(lp, key), key_id(lp, key)) else {
                continue;
            };
            let Some(target) = self.mob_loot_facts(lp, key) else {
                continue;
            };
            let drops = self.entity_interact_loot_at(
                lp,
                "minecraft:brush/armadillo",
                target,
                None,
                Some(&stack),
            );
            for d in drops {
                self.spawn_at_location(lp, at, 0.0, d);
            }
            self.server_play_sound(
                "minecraft:entity.armadillo.brush",
                [at.x, at.y, at.z],
                1.0,
                1.0,
            );
            let who = sunrise_sim::mobs::Who::Mob(mob_id);
            let ctx = self.who_context(lp, Some(who), None);
            self.post_game_event(lp, "minecraft:entity_interact", [at.x, at.y, at.z], ctx);
            return (self.hurt_and_break(lp, stack, 16), optional_event("brush"));
        }
        set_success("brush", false);
        (Some(stack), FAIL)
    }
    /// `EquipmentDispenseItemBehavior.dispenseEquipment`: the first living
    /// entity in front that `canEquipWithDispenser` gets one of the item.
    pub fn dispense_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: &mut ItemStack,
    ) -> bool {
        // The stack's own `equippable`: its slot and allowed entities, and `dispensable`.
        let Some(equippable) = equippable(self.items(), stack) else {
            return false;
        };
        let default = (self.items().get(&stack.item)).is_some_and(|info| info.equip_dispensable);
        let dispensable = sunrise_sim::item_sync::dispensable(stack, default);
        let Some(slot) = Slot::from_name(equippable.slot).filter(|_| dispensable) else {
            return false;
        };
        // Equippable.equipSound defaults to the generic armour sound.
        let sound = (self.items().get(&stack.item))
            .and_then(|info| info.equip_sound.clone())
            .or_else(|| Some("minecraft:item.armor.equip_generic".into()));
        let front = offset(pos, facing);
        let one = ItemStack {
            count: 1,
            ..stack.clone()
        };
        // `Equippable.canBeEquippedBy`, then the item's parts (`canEquip`) with the stack converted
        // once, for the entity in front.
        let targets = self.targets_at(lp, front);
        let prepared = self.common.equip_stack(stack);
        let guest_slots: Vec<(u32, u32, bool)> = {
            targets
                .iter()
                .filter_map(|t| match *t {
                    Target::Guest(conn) => {
                        let g = self.server.lan.as_ref()?.hub.guest(conn)?;
                        let items = crate::game::server_side::lan_crafting::record_view(
                            &self.server.players,
                            lp,
                            g.player,
                        )
                        .items;
                        let free = match slot {
                            Slot::OffHand => items.offhand.is_none(),
                            _ => slot.armor_index().is_some_and(|i| items.armor[i].is_none()),
                        };
                        Some((conn, g.entity_id as u32, free))
                    }
                    _ => None,
                })
                .collect()
        };
        let allows = |entity: u32, id: &str| {
            let data = equippable.allows(id);
            self.can_equip(lp, &prepared, equippable.slot, entity, id, data)
        };
        // LivingEntity.canEquipWithDispenser: alive, the slot usable, the
        // item's allowed entities, the slot empty and the dispenser rule.
        let target = targets.into_iter().find(|t| match *t {
            // Player.canUseSlot: every slot; the armour and the off hand are
            // the ones an equippable item can reach.
            Target::Player => {
                allows(self.own_entity_id(lp) as u32, "minecraft:player")
                    && match slot {
                        Slot::OffHand => lp.common.pl.offhand.is_none(),
                        _ => slot
                            .armor_index()
                            .is_some_and(|i| lp.common.pl.armor[i].is_none()),
                    }
            }
            Target::Guest(conn) => guest_slots
                .iter()
                .find(|(c, ..)| *c == conn)
                .is_some_and(|&(_, entity, free)| allows(entity, "minecraft:player") && free),
            // ArmorStand.canUseSlot: not a locked slot, and a hand needs arms.
            Target::Stand(key) => slot.stand_index().is_some_and(|s| {
                let (Some(stand), Some(id)) =
                    (lp.common.lv.bodies.armor_stands.get(key), key_id(lp, key))
                else {
                    return false;
                };
                allows(id, "minecraft:armor_stand")
                    && !stand.is_disabled(s)
                    && stand.equipment[s].is_none()
            }),
            Target::Mob(key) => {
                let (Some(m), Some(id), Some(synced)) = (
                    lp.common.lv.bodies.mobs.get(key),
                    key_id(lp, key),
                    mob_synced_ref(&lp.common.lv.store, key),
                ) else {
                    return false;
                };
                synced.alive()
                    && mob_can_use_slot(m, synced, slot)
                    && allows(id, &m.kind.id)
                    && mob_slot_item(m, slot).is_none()
                    && mob_can_dispenser_equip(m, slot)
            }
        });
        let Some(target) = target else {
            return false;
        };
        stack.count -= 1;
        // setItemSlot: onEquipItem plays the equip sound and the equip event.
        let (at, sound) = match target {
            Target::Guest(conn) => {
                // The guest's own turn: their state in place, so the slot, the
                // sound, the game event and the equipment sync run as for the host.
                let done = self
                    .for_player(lp, super::commands::Target::Guest(conn), |g, lp| {
                        g.put_on_player(lp, slot, &one)
                    })
                    .is_some();
                if !done {
                    stack.count += 1;
                    return false;
                }
                self.native_block_dispense_armor(
                    lp,
                    lp.common.lv.dim().id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                    "player",
                );
                return true;
            }
            Target::Player => {
                self.put_on_player(lp, slot, &one);
                self.native_block_dispense_armor(
                    lp,
                    lp.common.lv.dim().id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                    "player",
                );
                return true;
            }
            Target::Stand(key) => {
                if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key)
                    && let Some(s) = slot.stand_index()
                {
                    stand.equipment[s] = Some(one);
                }
                (key_position(lp, key), sound)
            }
            Target::Mob(key) => {
                let lv = &mut lp.common.lv;
                let sound = lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .zip(mob_synced_ref(&lv.store, key))
                    .and_then(|(m, synced)| {
                        mob_set_slot(m, slot, one);
                        // setGuaranteedDrop / setPersistenceRequired.
                        m.persistent = true;
                        if synced.silent() {
                            None
                        } else {
                            equip_sound(m, slot, sound)
                        }
                    });
                (key_position(lp, key), sound)
            }
        };
        if let Some(at) = at {
            if let Some(sound) = sound {
                self.server_play_sound(&sound, [at.x, at.y, at.z], 1.0, 1.0);
            }
            let who = match target {
                Target::Mob(key) => key_id(lp, key).map(sunrise_sim::mobs::Who::Mob),
                Target::Player | Target::Guest(_) | Target::Stand(_) => None,
            };
            let ctx = self.who_context(lp, who, None);
            self.post_game_event(lp, "minecraft:equip", [at.x, at.y, at.z], ctx);
        }
        self.native_block_dispense_armor(
            lp,
            lp.common.lv.dim().id(),
            [pos.0, pos.1, pos.2],
            &stack.item,
            match target {
                Target::Stand(_) => "armor_stand",
                Target::Mob(_) => "mob",
                Target::Player | Target::Guest(_) => "player",
            },
        );
        true
    }
    pub(in crate::game::server_side) fn dispense_glowstone(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(lp, target);
        if &*self.dispenser_block_name(lp, target) == "minecraft:respawn_anchor" {
            let charge = self
                .common
                .prop(state, "charges")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0);
            if charge != 4 {
                if let Some(next) = self
                    .common
                    .with_props(state, &[("charges", &(charge + 1).to_string())])
                {
                    self.level_set(lp, [target.0, target.1, target.2], next)?;
                    // RespawnAnchorBlock.charge: Context.of(null, newState).
                    self.post_block_game_event(
                        lp,
                        "minecraft:block_change",
                        [target.0, target.1, target.2],
                        None,
                        Some(next),
                    );
                }
                self.server_play_sound(
                    "minecraft:block.respawn_anchor.charge",
                    Self::center(target),
                    1.0,
                    1.0,
                );
                return Ok((shrink(stack), CLICK));
            }
            return Ok((Some(stack), FAIL));
        }
        Ok((self.default_execute(lp, pos, facing, stack), CLICK))
    }
    pub(in crate::game::server_side) fn dispense_honeycomb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(lp, target);
        // HoneycombItem.getWaxed, as the player's honeycomb waxes.
        let Some(waxed) = self.common.honeycomb_waxed(state) else {
            return Ok((
                self.default_execute(lp, pos, facing, stack),
                optional_event("honeycomb"),
            ));
        };
        set_success("honeycomb", true);
        self.level_set(lp, [target.0, target.1, target.2], waxed)?;
        lp.common
            .lv
            .level_events
            .push(sunrise_world::level::LevelEvent::LevelEvent {
                id: 3003,
                pos: Self::pos_of(target),
                data: 0,
                source: None,
            });
        self.server_process_level_events(lp)?;
        self.server_play_sound(
            "minecraft:item.honeycomb.wax_on",
            Self::center(target),
            1.0,
            1.0,
        );
        Ok((shrink(stack), CLICK))
    }
    pub(in crate::game::server_side) fn dispense_potion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let water = stack.potion() == Some("minecraft:water");
        let name = self.dispenser_block_name(lp, target);
        if !water || !self.in_block_tag("minecraft:convertible_to_mud", &name) {
            // The inner default behaviour dispenses, then the potion's own
            // events play on top.
            return Ok((
                self.dispense_default_in_level(lp, pos, facing, stack),
                CLICK,
            ));
        }
        // The server picks the splash positions with the level random.
        for _ in 0..5 {
            let r = lp.common.lv.world.random.get_mut();
            let p = [
                f64::from(pos.0) + r.next_double(),
                f64::from(pos.1 + 1),
                f64::from(pos.2) + r.next_double(),
            ];
            self.server_particle_at(
                lp,
                sunrise_sim::lan::server_effects::ServerParticle::simple(ParticleType::Splash),
                p,
                [0.0; 3],
            );
        }
        self.server_play_sound("minecraft:item.bottle.empty", Self::center(pos), 1.0, 1.0);
        self.post_block_game_event(
            lp,
            "minecraft:fluid_place",
            [pos.0, pos.1, pos.2],
            None,
            None,
        );
        if let Some(mud) = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:mud")
        {
            self.level_set(lp, [target.0, target.1, target.2], mud)?;
        }
        let bottle = ItemStack::new("minecraft:glass_bottle", 1);
        Ok((
            self.consume_with_remainder(lp, pos, facing, stack, bottle),
            CLICK,
        ))
    }
    pub(in crate::game::server_side) fn dispense_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Dispensed {
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
        {
            set_success("tnt", false);
            return (Some(stack), FAIL);
        }
        let front = offset(pos, facing);
        if self.sulfur_cube_swallow(lp, front, &stack) {
            return (shrink(stack), optional_event("tnt"));
        }
        let target = Self::pos_of(front);
        if !self.tnt_prime_allowed(lp, target) {
            set_success("tnt", false);
            return (Some(stack), FAIL);
        }
        set_success("tnt", true);
        // new PrimedTnt(level, x + 0.5, y, z + 0.5, null), its sound and ENTITY_PLACE.
        let rot =
            lp.common.lv.world.random.get_mut().next_double() * f64::from(std::f32::consts::TAU);
        self.add_primed_tnt(lp, target, rot, 80, None, None);
        self.server_play_sound(
            "minecraft:entity.tnt.primed",
            [
                f64::from(target.x) + 0.5,
                f64::from(target.y),
                f64::from(target.z) + 0.5,
            ],
            1.0,
            1.0,
        );
        self.post_block_game_event(
            lp,
            "minecraft:entity_place",
            [front.0, front.1, front.2],
            None,
            None,
        );
        (shrink(stack), CLICK)
    }

    pub(in crate::game::server_side) fn shear_beehive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Pos,
        tool: &ItemStack,
    ) -> Result<bool> {
        let state = self.block_at(lp, target);
        let name = self.dispenser_block_name(lp, target);
        let level = self
            .common
            .prop(state, "honey_level")
            .and_then(|v| v.parse::<i32>().ok());
        if !self.in_block_tag("minecraft:beehives", &name) || level.is_none_or(|l| l < 5) {
            return Ok(false);
        }
        self.server_play_sound(
            "minecraft:block.beehive.shear",
            Self::center(target),
            1.0,
            1.0,
        );
        // BeehiveBlock.dropHoneycomb (harvest/beehive), then
        // releaseBeesAndResetHoneyLevel and the shear event.
        let p = [target.0, target.1, target.2];
        for stack in
            self.interact_loot_at(lp, "minecraft:harvest/beehive", p, state, None, Some(tool))
        {
            self.pop_resource(lp, p, stack);
        }
        if let Some(reset) = self.common.with_props(state, &[("honey_level", "0")]) {
            self.level_set(lp, p, reset)?;
        }
        self.dispenser_empty_hive(lp, target, state);
        self.post_block_game_event(lp, "minecraft:shear", p, None, None);
        Ok(true)
    }
    /// `Sheep.setSheared` / `Bogged.setSheared` / `SnowGolem.setPumpkin(false)`: the mob's sheared slot.
    fn mark_sheared(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) {
        self.with_mob_synced(lp, key, |w| {
            if let Some(species) = w.species_mut() {
                species.set_sheared(true);
            }
        });
    }
    /// `ShearsDispenseItemBehavior.tryShearEntity`: the first live, ready
    /// `Shearable` in the block is sheared (an entity part's `IShearable` answer comes first).
    pub fn shear_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Pos,
        shears: &ItemStack,
    ) -> Result<bool> {
        for t in self.targets_at(lp, target) {
            // Entity.shearOffAllLeashConnections comes first, for any entity.
            if self.shear_off_leashes(lp, t) {
                return Ok(true);
            }
            let Target::Mob(key) = t else { continue };
            let part = self.part_shearable(lp, key, None, shears);
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let (Some(at), Some(entity_id)) = (key_position(lp, key), key_id(lp, key)) else {
                continue;
            };
            let Some(synced) = mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            if !synced.alive() || part.is_some_and(|(_, shearable)| !shearable) {
                continue;
            }
            let unsheared = synced.species().and_then(|species| species.sheared()) == Some(false);
            let kind = m.kind.id.clone();
            // shear(level, BLOCKS, tool): level.playSound(null, this, sound, BLOCKS, 1, 1).
            let shear_sound = |name: &'static str| {
                LevelSound::new(name, [at.x, at.y, at.z], 1.0, 1.0).in_source(SoundSource::Blocks)
            };
            match m.species() {
                _ if let Some((part, _)) = part => {
                    if self.part_shear(lp, key, part, None, shears).is_err() {
                        continue;
                    }
                }
                Species::SulfurCube if sulfur_cube::has_body(m) => {
                    // SulfurCube.shear: the swallowed block comes out at the
                    // passenger attachment, and nothing is swallowed for 5 s.
                    let height = f64::from(m.height());
                    let body = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .and_then(|m| m.take_body_equipment());
                    if let Some(body) = body {
                        self.spawn_at_location(lp, at, height, body);
                    }
                    // setItemSlot(BODY, EMPTY): an unequip.
                    let ctx =
                        self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(entity_id)), None);
                    self.post_game_event(lp, "minecraft:unequip", [at.x, at.y, at.z], ctx);
                    if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                        m.extra.ints[3] = sulfur_cube::PICKUP_TIMER;
                    }
                    self.server_play_sound(
                        "minecraft:entity.sulfur_cube.eject",
                        [at.x, at.y, at.z],
                        1.0,
                        1.0,
                    );
                }
                Species::Sheep if unsheared && !m.is_baby() => {
                    let color = sunrise_level::dyes::DYE_NAMES[m.extra.color as usize & 15];
                    self.play_bound_sound(
                        shear_sound("minecraft:entity.sheep.shear"),
                        entity_id,
                        None,
                    );
                    let drops = self.sequence_loot(
                        lp,
                        "minecraft:shearing/sheep",
                        &format!("minecraft:shearing/sheep/{color}"),
                        Some(shears),
                    );
                    for stack in drops {
                        for _ in 0..stack.count {
                            let one = ItemStack {
                                count: 1,
                                ..stack.clone()
                            };
                            self.spawn_at_location(lp, at, 1.0, one);
                            // Sheep.shear nudges each item with the sheep's own random.
                            let push = lp.common.lv.bodies.mobs.get_mut(key).map(|m| {
                                let r = &mut m.random;
                                [
                                    f64::from((r.next_float() - r.next_float()) * 0.1),
                                    f64::from(r.next_float() * 0.05),
                                    f64::from((r.next_float() - r.next_float()) * 0.1),
                                ]
                            });
                            let Some(push) = push else { continue };
                            let spawned = EntityId::new(self.server.next_entity)
                                .and_then(|id| lp.common.lv.store.by_id(id))
                                .and_then(|occupant| occupant.entity_key());
                            if let Some(item) = spawned {
                                let mut edit = self.edit_server(lp);
                                if let Some((mut actor, _)) = edit.turn_view(item) {
                                    let v = actor.velocity_mut();
                                    *v = Vec3::new(v.x + push[0], v.y + push[1], v.z + push[2]);
                                }
                            }
                        }
                    }
                    self.mark_sheared(lp, key);
                }
                Species::Bogged if unsheared => {
                    let height = f64::from(m.height());
                    self.play_bound_sound(
                        shear_sound("minecraft:entity.bogged.shear"),
                        entity_id,
                        None,
                    );
                    let drops = self.sequence_loot(
                        lp,
                        "minecraft:shearing/bogged",
                        "minecraft:shearing/bogged",
                        Some(shears),
                    );
                    for stack in drops {
                        self.spawn_at_location(lp, at, height, stack);
                    }
                    self.mark_sheared(lp, key);
                }
                Species::SnowGolem if unsheared => {
                    let eye = m.eye_height();
                    self.play_bound_sound(
                        shear_sound("minecraft:entity.snow_golem.shear"),
                        entity_id,
                        None,
                    );
                    self.mark_sheared(lp, key);
                    let drops = self.sequence_loot(
                        lp,
                        "minecraft:shearing/snow_golem",
                        "minecraft:shearing/snow_golem",
                        Some(shears),
                    );
                    for stack in drops {
                        self.spawn_at_location(lp, at, eye, stack);
                    }
                }
                // CopperGolem.shear: the antenna's flower drops 1.5 up.
                Species::CopperGolem if self.common.golem_shearable(&lp.common, key) => {
                    self.play_bound_sound(
                        shear_sound("minecraft:entity.copper_golem.shear"),
                        entity_id,
                        None,
                    );
                    let antenna = lp.common.lv.bodies.mobs.get_mut(key).and_then(|m| {
                        let antenna = m.saddle_item();
                        // setItemSlot(EQUIPMENT_SLOT_ANTENNA, EMPTY): an unequip.
                        m.set_saddle(None);
                        antenna
                    });
                    let ctx =
                        self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(entity_id)), None);
                    self.post_game_event(lp, "minecraft:unequip", [at.x, at.y, at.z], ctx);
                    if let Some(antenna) = antenna {
                        self.spawn_at_location(lp, at, 1.5, antenna);
                    }
                }
                Species::Mooshroom if !m.is_baby() => {
                    self.shear_mooshroom(lp, key, None, shears);
                }
                _ => continue,
            }
            self.native_block_shear_entity(
                lp,
                lp.common.lv.dim().id(),
                [target.0, target.1, target.2],
                entity_id,
                &kind,
            );
            self.post_block_game_event(
                lp,
                "minecraft:shear",
                [target.0, target.1, target.2],
                None,
                None,
            );
            return Ok(true);
        }
        Ok(false)
    }
    /// `Entity.shearOffAllLeashConnections(null)`: the entity's own lead and
    /// every lead held by it (within a 32 block box around its centre) drop;
    /// a shear game event at the entity and a snip at its block follow.
    pub(in crate::game) fn shear_off_leashes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> bool {
        use sunrise_sim::mobs::{Who, leash::Holder};
        let (holder, centre, own) = match t {
            Target::Mob(key) => {
                let Some((id, b)) = key_id(lp, key).zip(lp.common.lv.store.view().bounds(key))
                else {
                    return false;
                };
                (Holder::Mob(id), b.center(), Some(key))
            }
            Target::Player => {
                let Some(v) = self.player_view(lp) else {
                    return false;
                };
                (Holder::Player, v.bounds.center(), None)
            }
            Target::Guest(_) | Target::Stand(_) => return false,
        };
        let area = Aabb::new(centre, centre).inflate(Vec3::new(16.0, 16.0, 16.0));
        let view = lp.common.lv.store.view();
        let mut leashed: Vec<(u32, EntityKey)> = view
            .iter_bases()
            .filter(|(_, base)| !base.is_removed())
            .filter_map(|(at, base)| {
                let m = lp.common.lv.bodies.mobs.get(at)?;
                (m.extra.leash == Some(holder)
                    && view.bounds(at).is_some_and(|b| overlaps(b, area)))
                .then(|| (base.id.get(), at))
            })
            .collect();
        leashed.sort_unstable_by_key(|&(id, _)| id);
        let own_leashed = own.is_some_and(|key| {
            lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(|m| m.extra.leash.is_some())
        });
        if leashed.is_empty() && !own_leashed {
            return false;
        }
        // Leashable.dropLeash: a lead item at the leashed entity's feet.
        let mut drop = |game: &mut Self, key: EntityKey| {
            let removed = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .is_some_and(|m| sunrise_sim::mobs::leash::remove(m).is_some());
            if removed && let Some(at) = key_position(lp, key) {
                game.spawn_at_location(lp, at, 0.0, ItemStack::new("minecraft:lead", 1));
            }
        };
        if let Some(key) = own.filter(|_| own_leashed) {
            drop(self, key);
        }
        for (_, key) in leashed {
            drop(self, key);
        }
        let (at, who) = match t {
            Target::Mob(key) => {
                let (Some(at), Some(id)) = (key_position(lp, key), key_id(lp, key)) else {
                    return true;
                };
                (at, Who::Mob(id))
            }
            _ => (
                lp.common
                    .pl
                    .player
                    .as_ref()
                    .map_or(Vec3::ZERO, |p| p.position),
                Who::Player,
            ),
        };
        let ctx = self.who_context(lp, Some(who), None);
        self.post_game_event(lp, "minecraft:shear", [at.x, at.y, at.z], ctx);
        let block = [at.x.floor() + 0.5, at.y.floor() + 0.5, at.z.floor() + 0.5];
        self.server_play_sound("minecraft:item.shears.snip", block, 1.0, 1.0);
        true
    }
    /// `SulfurCubeBlockDispenseItemBehavior.dispenseBlock`: the first sulfur
    /// cube in the block that `equipItem`s the stack swallows one.
    pub fn sulfur_cube_swallow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Pos,
        stack: &ItemStack,
    ) -> bool {
        let cubes: Vec<EntityKey> = self
            .targets_at(lp, target)
            .into_iter()
            .filter_map(|t| match t {
                Target::Mob(key)
                    if lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .is_some_and(|m| m.species() == Species::SulfurCube) =>
                {
                    Some(key)
                }
                _ => None,
            })
            .collect();
        for key in cubes {
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            if m.is_baby() || m.extra.body_id() == Some(&*stack.item) {
                continue;
            }
            let height = f64::from(m.height());
            let (Some(at), Some(id)) = (key_position(lp, key), key_id(lp, key)) else {
                continue;
            };
            // The swallowed block comes out on top (the passenger attachment).
            let old = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .and_then(|m| m.take_body_equipment());
            if let Some(old) = old {
                self.spawn_at_location(lp, at, height, old);
            }
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            m.extra.set_body_stack(Some(ItemStack {
                count: 1,
                ..stack.clone()
            }));
            m.persistent = true;
            // setItemSlot: a body item without `equippable` posts UNEQUIP.
            let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(id)), None);
            self.post_game_event(lp, "minecraft:unequip", [at.x, at.y, at.z], ctx);
            self.server_play_sound(
                "minecraft:entity.sulfur_cube.absorb",
                [at.x, at.y, at.z],
                1.0,
                1.0,
            );
            return true;
        }
        false
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::cart_rails::CartRailsGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::equip_answers::EquipAnswersGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_abilities::ItemAbilitiesGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt2 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
