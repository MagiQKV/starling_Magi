use crate::game::ServerGame;
use crate::game::block_entity_ticks::Enclosing;
use crate::game::loot_facts::{ServerLootEffects, ServerLootSources, level_weather};
use crate::game::server_side::level_loan::LevelLoanScope;
use crate::game::server_side::levels::LevelId;
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, identifier::Identifier, position::BlockPos};
use sunrise_game_data::Result;
use sunrise_gameplay::block_entity_ticks::block_ticking_at;
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
use sunrise_level::loot_caps::LevelLootEffects;
use sunrise_level::world::loan::RandomLoan;
use sunrise_level::{
    block_entities::{Pos, Ticking},
    containers::{BlockEntity, FurnaceKind},
};
use sunrise_sim::furnace::FurnaceCooking;
use sunrise_world::loot::access::{
    LevelFacts, LootCx, LootFacts, LootLevelReads, LootOps, LootParam, ParamSet,
};
use sunrise_world::loot::roll_random::RollRandom;
use sunrise_world::registry::BlockStateId;

/// A furnace tick after its burn countdown, with what the post-effects compare against.
pub(in crate::game) struct FurnaceBegun {
    timer: i32,
    out_fuel: Option<Arc<str>>,
    input: Option<Arc<str>>,
    output_count: u32,
    needs_part: bool,
    was_lit: bool,
    unlit_ready: bool,
}

impl FurnaceBegun {
    /// Whether the tick can start a burn: only then the fuel's burn time and speed are evaluated on the level stream.
    pub(in crate::game) fn needs_fuel(&self) -> bool {
        self.unlit_ready
    }
}

impl Drop for Enclosing<'_, '_> {
    fn drop(&mut self) {
        // A pass that ended early left its own; a pass in progress is known by them.
        self.game.server.item_columns = None;
        if let Some(scratch) = self.scratch.take() {
            (
                self.game.server.item_columns,
                self.game.spawner_tick_positions,
                self.game.trial_spawner_tick_positions,
            ) = scratch;
        }
    }
}

impl ServerGame<'_> {
    /// `LevelChunk.isTicking` (block coordinates): a block-ticking chunk from
    /// every player's tickets (`update_chunk_tickets`), its entities loaded
    /// (`ServerLevel.areEntitiesLoaded`).
    pub fn block_ticking_area(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        let pending = lp.common.lv.world.entities_pending.clone();
        move |x, z| block_ticking_at(&levels, &pending, x, z)
    }
    /// `AbstractFurnaceBlockEntity.serverTick` of the furnace at `pos` on its own level loan: the one-furnace form of the pass's choreography.
    pub fn tick_furnace(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Result<()> {
        let Some(begun) = self.furnace_begin(lp, pos) else {
            return Ok(());
        };
        let fuel = if begun.needs_fuel() {
            self.with_random_stretch(lp, |game, lp, random| {
                game.furnace_fuel(lp, pos, &begun, random)
            })?
        } else {
            None
        };
        self.furnace_finish(lp, pos, begun, fuel)
    }
    /// One bounded stretch with `Level.random` lent out of the turn's level, restored on every exit.
    fn with_random_stretch<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stretch: impl FnOnce(
            &mut Self,
            &mut crate::game::server_side::ServerTurn,
            &mut dyn RollRandom,
        ) -> R,
    ) -> Result<R> {
        let level = lp.common.lv.dim();
        let id = LevelId::loaded(lp, self, level)
            .ok_or_else(|| format!("{} is not loaded: its random cannot be lent", level.id()))?;
        let mut scope = LevelLoanScope::<RandomLoan>::open(self, lp, id)
            .map_err(|error| format!("the level random cannot be lent: {error:?}"))?;
        let out = scope.run(|game, lp, loan| stretch(game, lp, &mut loan.random));
        scope
            .finish()
            .map_err(|fault| format!("the level random was not restored: {fault:?}"))?;
        Ok(out.map_err(|fault| format!("the level random is not lent: {fault:?}"))?)
    }
    /// The furnace's burn countdown (`AbstractFurnaceBlockEntity.serverTick` before the loot context is built); `None` when no furnace is at `pos`.
    pub(in crate::game) fn furnace_begin(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<FurnaceBegun> {
        let (timer, out_fuel, input, output_count) =
            match lp.common.lv.world.block_entities.get(&pos) {
                Some(BlockEntity::Furnace(f)) => (
                    f.cooking_timer,
                    (f.lit_remaining <= 1)
                        .then(|| f.items[1].as_ref().map(|s| s.item.clone()))
                        .flatten(),
                    f.items[0].as_ref().map(|s| s.item.clone()),
                    f.items[2].as_ref().map_or(0, |s| s.count),
                ),
                _ => return None,
            };
        let needs_part = mod_api::__private::has_part_hook(mod_api::HookId::CraftingRemainder)
            && matches!(lp.common.lv.world.block_entities.get(&pos), Some(BlockEntity::Furnace(f))
                if f.lit_remaining <= 1 && f.items[1].as_ref().is_some_and(|s|
                    mod_api::__private::item_listens(mod_api::HookId::CraftingRemainder, &s.item)));
        let Some(BlockEntity::Furnace(furnace)) = lp.common.lv.world.block_entities.get_mut(&pos)
        else {
            return None;
        };
        let was_lit = furnace.count_down_burn();
        let unlit_ready =
            furnace.lit_remaining <= 0 && furnace.items[0].is_some() && furnace.items[1].is_some();
        Some(FurnaceBegun {
            timer,
            out_fuel,
            input,
            output_count,
            needs_part,
            was_lit,
            unlit_ready,
        })
    }
    /// The cooking fuel's burn time and speed, drawn on `random` with shared reads only; `None` when the tick does not ask for them.
    pub(in crate::game) fn furnace_fuel(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        begun: &FurnaceBegun,
        random: &mut dyn RollRandom,
    ) -> Option<(i32, f32)> {
        let Some(BlockEntity::Furnace(furnace)) = lp.common.lv.world.block_entities.get(&pos)
        else {
            return None;
        };
        let furnace = furnace.clone();
        let level = &lp.common.lv;
        let tags = self.server.world_tables.0.as_ref()?.tag_generation();
        let items = world_items!(self);
        let sources = ServerLootSources::new(&self.common, level, tags, items.loot_generation());
        let level_id =
            Identifier::parse(level.dim().id()).expect("a dimension id is an identifier");
        let clocks = self.common.ui.clocks.loot_values();
        let reads = sources.reads(
            LevelFacts {
                id: &level_id,
                game_time: self.common.level_data.game_time,
                day_time: self.common.day_time(level),
            },
            &clocks,
            level_weather(level),
        );
        let mut server_effects = ServerLootEffects::new();
        let mut effects = LevelLootEffects {
            structures: &mut server_effects.structures,
            maps: &mut server_effects.maps,
        };
        let registries = ItemRegistries::bind(tags);
        let caps = ItemCaps::new(items, &registries);
        let facts = LootFacts {
            set: ParamSet::default()
                .with(LootParam::Origin)
                .with(LootParam::BlockState),
            origin: Some(Vec3::new(
                f64::from(pos.0) + 0.5,
                f64::from(pos.1) + 0.5,
                f64::from(pos.2) + 0.5,
            )),
            this: None,
            target: None,
            interacting: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: None,
            tool_extra: None,
            explosion_radius: None,
            block: Some(reads.block(BlockPos::new(pos.0, pos.1, pos.2))),
            enchantment_level: None,
            enchantment_active: None,
            container: None,
            luck: 0.0,
        };
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
            stream: random,
        };
        let loot = items.loot_generation();
        let mut resolved = None;
        furnace.prepare_tick(
            &self.common.loop_context,
            world_recipes!(self),
            items,
            begun.was_lit,
            |fuel| {
                let values = sunrise_sim::furnace::stack_fuel_values(loot, fuel, &mut cx);
                resolved = Some(values);
                values
            },
        );
        resolved
    }
    /// The rest of the furnace tick after its fuel was evaluated: the cooking step, the block's `lit` following it and the mod hooks.
    pub(in crate::game) fn furnace_finish(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        begun: FurnaceBegun,
        fuel: Option<(i32, f32)>,
    ) -> Result<()> {
        let FurnaceBegun {
            timer,
            out_fuel,
            input,
            output_count,
            needs_part,
            was_lit,
            ..
        } = begun;
        let mut drops = Vec::new();
        let (lit, burning, smelted, smelting, fueled) = {
            let Some(BlockEntity::Furnace(furnace)) = lp.common.lv.world.block_entities.get(&pos)
            else {
                return Ok(());
            };
            let items = world_items!(self);
            let plan = furnace.prepare_tick(
                &self.common.loop_context,
                world_recipes!(self),
                items,
                was_lit,
                |_| fuel.expect("the fuel was evaluated on the pass loan"),
            );
            let step = if needs_part {
                let mut furnace = furnace.clone();
                let step = plan.apply(&mut furnace, &mut drops, |s| self.crafting_remainder(lp, s));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::Furnace(furnace));
                step
            } else {
                let Some(BlockEntity::Furnace(furnace)) =
                    lp.common.lv.world.block_entities.get_mut(&pos)
                else {
                    return Ok(());
                };
                plan.apply(furnace, &mut drops, |s| {
                    sunrise_sim::crafting::CraftingRemainder::crafting_remainder(items, s)
                })
            };
            let Some(BlockEntity::Furnace(f)) = lp.common.lv.world.block_entities.get(&pos) else {
                return Ok(());
            };
            let burning = out_fuel.filter(|_| step.consumed_fuel);
            let smelted = f.items[2]
                .as_ref()
                .filter(|after| after.count > output_count)
                .map(|after| (input.clone(), after.item.clone()));
            let started = timer == 0 && f.cooking_timer > 0;
            let smelting = started
                .then(|| f.items[0].as_ref().map(|item| item.item.clone()))
                .flatten();
            (step.lit, burning, smelted, smelting, step.consumed_fuel)
        };
        // `burn` and consuming fuel set the changed flag, so a smelt or a refuel tells comparators while LIT stays.
        if smelted.is_some() || fueled {
            self.container_changed(lp, pos);
        }
        if let Some(item) = smelting {
            self.native_furnace_start_smelt(lp, [pos.0, pos.1, pos.2], &item);
        }
        if let Some(fuel) = burning {
            self.native_furnace_burn(lp, [pos.0, pos.1, pos.2], &fuel);
        }
        if let Some((Some(item), result)) = smelted {
            self.native_furnace_smelt(lp, [pos.0, pos.1, pos.2], &item, &result);
        }
        for stack in drops {
            self.campfire_drop(lp, pos, stack);
        }
        let Some(lit) = lit else {
            if matches!(lp.common.lv.world.block_entities.get(&pos), Some(BlockEntity::Furnace(f)) if f.idle())
            {
                lp.common.lv.world.block_entities.sleep(pos);
            }
            return Ok(());
        };
        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
        if let Some(mut s) = self.common.pack.assets.registry.state(state).cloned()
            && s.properties.contains_key("lit")
        {
            s.properties.insert("lit".into(), lit.to_string());
            if let Ok(id) = self.common.pack.assets.registry.resolve(&s) {
                self.level_set(lp, [pos.0, pos.1, pos.2], id)?;
            }
        }
        Ok(())
    }
    pub fn bind_server_ticking_states(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        lp.common.lv.world.block_entities.set_mod_ticker_states(
            sunrise_gameplay_common::game::api_values::block_state::mod_ticker_states(
                mod_api::LogicalSide::Server,
            ),
        );
        let states = self.ticking_states();
        lp.common.lv.world.block_entities.set_states(states);
    }
    /// `BlockState.getTicker` of every state, for the block entities ticked
    /// here. A creaking heart keeps its slot while uprooted (see
    /// `tick_creaking_heart`).
    pub fn ticking_states(&self) -> Vec<Ticking> {
        let registry = self.common.pack.assets.registry;
        (0..registry.len())
            .map(|i| {
                let state = BlockStateId(i as u32);
                let name: &str = &self.common.res.facts().get(state).name;
                let factory = sunrise_game_data::block_entity_types::factory_block(name);
                match factory {
                    "minecraft:hopper"
                    | "minecraft:crafter"
                    | "minecraft:beacon"
                    | "minecraft:creaking_heart"
                    | "minecraft:spawner"
                    | "minecraft:trial_spawner"
                    | "minecraft:vault"
                    | "minecraft:beehive"
                    | "minecraft:bee_nest"
                    | "minecraft:brewing_stand"
                    | "minecraft:daylight_detector"
                    | "minecraft:end_gateway"
                    // Lit, cookTick; unlit, cooldownTick.
                    | "minecraft:campfire"
                    | "minecraft:soul_campfire" => Ticking::Yes,
                    // Every state but dry has a ticker.
                    "minecraft:potent_sulfur" => {
                        let dry = registry
                            .state(state)
                            .and_then(|s| s.properties.get("potent_sulfur_state"))
                            .is_some_and(|v| v == "dry");
                        if dry { Ticking::Idle } else { Ticking::Yes }
                    }
                    "minecraft:jukebox" => {
                        let record = registry
                            .state(state)
                            .and_then(|s| s.properties.get("has_record"))
                            .is_some_and(|v| v == "true");
                        if record { Ticking::Yes } else { Ticking::Idle }
                    }
                    n if FurnaceKind::from_block(n).is_some() => Ticking::Yes,
                    _ => Ticking::No,
                }
            })
            .collect()
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_block_states::NativeBlockStatesGameExt1 as _;
