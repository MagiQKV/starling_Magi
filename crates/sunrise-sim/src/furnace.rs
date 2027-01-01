//! `AbstractFurnaceBlockEntity`'s cooking over the furnace data the chunk
//! holds (`containers::Furnace`): it needs the recipes, so it lives above them.
use crate::{
    containers::{Furnace, recipe_used_key},
    crafting::Recipes,
    items::{ItemStack, Items, item_max_stack},
};
use sunrise_core::identifier::Identifier;
use sunrise_items::item_data::cooking_fuel::{self, CookingFuel, Resolvable};
use sunrise_world::loot::{
    access::{LootCx, LootItems},
    bind::LootGeneration,
    providers::{eval_cooking_fuel, eval_cooking_speed, eval_float, eval_int},
    tree::CookingFuelId,
    visit::VisitStack,
};
use sunrise_world::native_load_context::LoopContext;

/// The furnace methods that read the recipes.
pub trait FurnaceCooking {
    /// `AbstractFurnaceBlockEntity.setItem` on the input slot: anything but
    /// the same item with the same components restarts cooking, with the
    /// total time of the new input's recipe (200 ticks without one).
    fn set_input(&mut self, context: &LoopContext, recipes: &Recipes, stack: Option<ItemStack>);
    /// `recipesUsed`, each recipe with its `experience` (0 for one this data pack does
    /// not have), in the order `getRecipesToAwardAndPopExperience` pays them.
    fn recipe_experience(&self, recipes: &Recipes) -> Vec<(u32, f32)>;
    /// A menu click wrote its slots into `items`, and `before` was the input
    /// slot until then: the menu called `setItem` on it only if it changed
    /// (`Slot.setByPlayer`; partial takes and merges keep the stack).
    fn input_clicked(
        &mut self,
        context: &LoopContext,
        recipes: &Recipes,
        before: Option<ItemStack>,
    );
    /// Count down before building the loot context, which can read this block entity.
    fn count_down_burn(&mut self) -> bool;
    fn prepare_tick<'r>(
        &self,
        context: &LoopContext,
        recipes: &'r Recipes,
        items: &Items,
        was_lit: bool,
        resolve: impl FnOnce(&CookingFuel) -> (i32, f32),
    ) -> FurnaceTick<'r>;
    fn idle(&self) -> bool;
}
impl FurnaceCooking for Furnace {
    fn set_input(&mut self, context: &LoopContext, recipes: &Recipes, stack: Option<ItemStack>) {
        let same = match (&self.items[0], &stack) {
            (Some(old), Some(new)) => old.same_item_same_components(new),
            _ => false,
        };
        self.items[0] = stack;
        if !same {
            self.cooking_total = self.items[0]
                .as_ref()
                .and_then(|input| recipes.cook(context, self.kind.recipe_type(), input))
                .map_or(200, |recipe| total_time(recipe.time, self.speed));
            self.cooking_timer = 0;
        }
    }
    fn recipe_experience(&self, recipes: &Recipes) -> Vec<(u32, f32)> {
        self.recipes_used
            .iter()
            .map(|(id, count)| (*count, recipes.cooking_experience(id)))
            .collect()
    }
    fn input_clicked(
        &mut self,
        context: &LoopContext,
        recipes: &Recipes,
        before: Option<ItemStack>,
    ) {
        if self.items[0] != before {
            let after = std::mem::replace(&mut self.items[0], before);
            self.set_input(context, recipes, after);
        }
    }
    fn count_down_burn(&mut self) -> bool {
        let was_lit = self.lit_remaining > 0;
        if was_lit {
            self.lit_remaining -= 1;
        }
        was_lit
    }

    fn prepare_tick<'r>(
        &self,
        context: &LoopContext,
        recipes: &'r Recipes,
        items: &Items,
        was_lit: bool,
        resolve: impl FnOnce(&CookingFuel) -> (i32, f32),
    ) -> FurnaceTick<'r> {
        let lit = self.lit_remaining > 0;
        let action = match (&self.items[0], &self.items[1]) {
            (None, _) if lit => CookAction::Reset,
            (Some(input), fuel) if lit || fuel.is_some() => {
                match recipes.cook(context, self.kind.recipe_type(), input) {
                    None => CookAction::None,
                    Some(recipe) => {
                        let max = item_max_stack(items, &recipe.result);
                        if self.items[2].as_ref().is_none_or(|out| {
                            out.same_item_same_components(&recipe.result)
                                && out.count + recipe.result.count <= max
                        }) {
                            let ignition = (!lit).then(|| {
                                fuel.as_ref()
                                    .and_then(|stack| cooking_fuel::for_stack(items, stack))
                                    .map_or((0, 1.0), resolve)
                            });
                            CookAction::Cook(recipe, ignition)
                        } else {
                            CookAction::Reset
                        }
                    }
                }
            }
            _ => CookAction::Decay,
        };
        FurnaceTick {
            action,
            was_lit,
            lit,
        }
    }

    fn idle(&self) -> bool {
        self.lit_remaining <= 0
            && self.cooking_timer <= 0
            && !(self.items[0].is_some() && self.items[1].is_some())
    }
}
/// The read phase of `AbstractFurnaceBlockEntity.serverTick` has finished;
/// apply its decision to the same furnace before processing another tick.
pub struct FurnaceTick<'r> {
    action: CookAction<'r>,
    was_lit: bool,
    lit: bool,
}

enum CookAction<'r> {
    None,
    Reset,
    Decay,
    Cook(&'r crate::crafting::Cooking, Option<(i32, f32)>),
}

pub struct FurnaceTickResult {
    /// `Some(lit)` when the block's LIT property must change.
    pub lit: Option<bool>,
    /// The tick actually consumed a fuel, not merely wrote a duration.
    pub consumed_fuel: bool,
}

impl FurnaceTick<'_> {
    pub fn apply(
        self,
        furnace: &mut Furnace,
        drops: &mut Vec<ItemStack>,
        remainder: impl FnOnce(&ItemStack) -> Option<ItemStack>,
    ) -> FurnaceTickResult {
        let mut lit = self.lit;
        let mut consumed_fuel = false;
        match self.action {
            CookAction::None => {}
            CookAction::Reset => furnace.cooking_timer = 0,
            CookAction::Decay if furnace.cooking_timer > 0 => {
                // Mth.clamp is min(max(v, 0), max), also for negative totals.
                furnace.cooking_timer = (furnace.cooking_timer - 2)
                    .max(0)
                    .min(furnace.cooking_total);
            }
            CookAction::Decay => {}
            CookAction::Cook(recipe, ignition) => {
                if let Some((time, speed)) = ignition {
                    furnace.lit_remaining = time;
                    furnace.lit_total = time;
                    furnace.speed = speed;
                    if furnace.cooking_total > 0 && furnace.cooking_timer < furnace.cooking_total {
                        let ratio = furnace.cooking_timer as f32 / furnace.cooking_total as f32;
                        furnace.cooking_total = total_time(recipe.time, speed);
                        furnace.cooking_timer =
                            (ratio * furnace.cooking_total as f32).ceil() as i32;
                    }
                    if time > 0 {
                        // consumeFuel: leave the remainder in the emptied slot, or drop it.
                        if let Some(fuel) = furnace.items[1].as_mut() {
                            let remainder = remainder(fuel);
                            fuel.count -= 1;
                            if fuel.count == 0 {
                                furnace.items[1] = remainder;
                            } else if let Some(remainder) = remainder {
                                drops.push(remainder);
                            }
                            consumed_fuel = true;
                        }
                        lit = true;
                    }
                }
                if lit {
                    furnace.cooking_timer += 1;
                    if furnace.cooking_timer >= furnace.cooking_total {
                        furnace.cooking_timer = 0;
                        furnace.cooking_total = total_time(recipe.time, furnace.speed);
                        match &mut furnace.items[2] {
                            Some(out) => out.count += recipe.result.count,
                            None => furnace.items[2] = Some(recipe.result.clone()),
                        }
                        *furnace
                            .recipes_used
                            .entry(recipe_used_key(&recipe.id))
                            .or_insert(0) += 1;
                        // burn: drying a wet sponge fills a bucket in the fuel slot.
                        if furnace.items[0]
                            .as_ref()
                            .is_some_and(|s| &*s.item == "minecraft:wet_sponge")
                            && furnace.items[1]
                                .as_ref()
                                .is_some_and(|s| &*s.item == "minecraft:bucket")
                        {
                            furnace.items[1] = Some(ItemStack::new("minecraft:water_bucket", 1));
                        }
                        if let Some(input) = furnace.items[0].as_mut() {
                            input.count -= 1;
                            if input.count == 0 {
                                furnace.items[0] = None;
                            }
                        }
                    }
                } else {
                    furnace.cooking_timer = 0;
                }
            }
        }
        FurnaceTickResult {
            lit: (self.was_lit != lit).then_some(lit),
            consumed_fuel,
        }
    }
}

/// `getBurnDuration` and `getSpeedMultiplier` of a named K-P1 cooking fuel on one visit stack and the pass loan's stream, with the safe getters' `0` and `1.0` on a failure.
pub fn named_fuel_values<I: LootItems>(
    loot: &LootGeneration,
    fuel: CookingFuelId,
    cx: &mut LootCx<'_, '_, I>,
) -> (i32, f32) {
    let mut visit = VisitStack::default();
    let burn = eval_cooking_fuel(loot, fuel, cx, &mut visit).unwrap_or(0);
    let speed = eval_cooking_speed(loot, fuel, cx, &mut visit).unwrap_or(1.0);
    (burn, speed)
}

/// The same getters for a stack's `cooking_fuel` component, each field a constant or the named provider it references; an unknown name takes the failure default.
pub fn stack_fuel_values<I: LootItems>(
    loot: &LootGeneration,
    fuel: &CookingFuel,
    cx: &mut LootCx<'_, '_, I>,
) -> (i32, f32) {
    let mut visit = VisitStack::default();
    let burn = match &fuel.burn_time {
        Resolvable::Constant(value) => *value,
        Resolvable::Reference(key) => Identifier::parse(key)
            .ok()
            .and_then(|id| loot.int_provider_id(&id))
            .and_then(|id| eval_int(loot, id, cx, &mut visit).ok())
            .unwrap_or(0),
    };
    let speed = match &fuel.speed_multiplier {
        Resolvable::Constant(value) => *value,
        Resolvable::Reference(key) => Identifier::parse(key)
            .ok()
            .and_then(|id| loot.float_provider_id(&id))
            .and_then(|id| eval_float(loot, id, cx, &mut visit).ok())
            .unwrap_or(1.0),
    };
    (burn, speed)
}

fn total_time(time: u32, speed: f32) -> i32 {
    if speed > 0.0 {
        (time as f32 / speed).ceil() as i32
    } else {
        time as i32
    }
}

#[cfg(test)]
mod loot_fixture {
    use serde_json::Value;
    use std::{collections::HashMap, sync::Arc};
    use sunrise_core::{geometry::Vec3, identifier::Identifier, position::BlockPos};
    use sunrise_game_data::tags::{TagGeneration, TagSources};
    use sunrise_items::{
        items::Items,
        loot_caps::{ItemCaps, ItemRegistries},
    };
    use sunrise_world::loot::access::{
        BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef,
        LevelFacts, LootBlockDefinition, LootCx, LootEffects, LootError, LootFacts, LootLevelReads,
        LootNbtRead, LootOps, MapId, MapSpec, ParamSet, WeatherFacts,
    };
    use sunrise_world::loot::bind::{
        GenerationSources, LootGeneration, LootRegistry, NamedFamily, NamedValues,
    };
    use sunrise_world::loot::kinds::RegistryKind;
    use sunrise_world::loot::roll_random::RollRandom;
    use sunrise_world::rows::{BlockRow, RegistryRows, RowRegistry};

    struct NoRows;

    impl RegistryRows for NoRows {
        fn row(&self, _registry: RowRegistry, _id: &Identifier) -> Option<u32> {
            None
        }

        fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
            false
        }
    }

    struct Sources<'g>(&'g TagGeneration);

    impl GenerationSources for Sources<'_> {
        fn rows(&self) -> &dyn RegistryRows {
            self.0
        }

        fn has_entry(&self, _registry: RegistryKind, _id: &Identifier) -> bool {
            false
        }

        fn has_tag(&self, _registry: RegistryKind, _tag: &Identifier) -> bool {
            false
        }

        fn has_row_tag(&self, _registry: RowRegistry, _tag: &Identifier) -> bool {
            false
        }

        fn has_param_set(&self, _id: &Identifier) -> bool {
            false
        }

        fn registered(&self) -> Option<&dyn LootRegistry> {
            None
        }
    }

    struct Definition(Identifier);

    impl LootBlockDefinition for Definition {
        fn id(&self) -> &Identifier {
            &self.0
        }

        fn property(&self, _name: &str) -> Option<BlockPropertyKind<'_>> {
            None
        }
    }

    struct Reads {
        level: Identifier,
        clocks: ClockValues,
        definition: Definition,
    }

    impl LootLevelReads for Reads {
        fn level(&self) -> LevelFacts<'_> {
            LevelFacts {
                id: &self.level,
                game_time: 0,
                day_time: 0,
            }
        }

        fn clocks(&self) -> &ClockValues {
            &self.clocks
        }

        fn weather(&self) -> WeatherFacts {
            WeatherFacts::default()
        }

        fn block(&self, _at: BlockPos) -> BlockFacts<'_> {
            BlockFacts {
                block: BlockRow(0),
                properties: &[],
                definition: &self.definition,
                entity: None,
            }
        }

        fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
            false
        }

        fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
            EnvValue::Bool(false)
        }

        fn storage(&self, _id: &Identifier) -> Option<&dyn LootNbtRead> {
            None
        }

        fn score(&self, _holder: &str, _objective: &str) -> Option<i32> {
            None
        }
    }

    struct NoEffects;

    impl LootEffects for NoEffects {
        fn nearest_structure(
            &mut self,
            _tag: HolderSetRef,
            _from: BlockPos,
            _radius: i32,
            _skip_known: bool,
        ) -> Option<BlockPos> {
            None
        }

        fn create_map(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
            Ok(MapId(0))
        }
    }

    pub(super) struct LootFixture {
        tags: TagGeneration,
        loot: LootGeneration,
    }

    impl LootFixture {
        pub(super) fn new(named_values: &[(NamedFamily, &str, Value)]) -> Self {
            let tags = TagGeneration::bind(&NoRows, &TagSources::default());
            let mut named = NamedValues::default();
            for (family, name, value) in named_values {
                named.insert(*family, &Identifier::parse(name).unwrap(), value.clone());
            }
            let loot = LootGeneration::bind(&named, &Sources(&tags)).unwrap();
            Self { tags, loot }
        }

        pub(super) fn with_cx<R>(
            &self,
            stream: &mut dyn RollRandom,
            run: impl FnOnce(&LootGeneration, &mut LootCx<'_, '_, ItemCaps<'_>>) -> R,
        ) -> R {
            let items = Items::for_tests(HashMap::new());
            let registries = ItemRegistries::bind(&self.tags);
            let caps = ItemCaps::new(&items, &registries);
            let layout = ClockLayout::builtin();
            let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
            let reads = Reads {
                level: Identifier::parse("test:level").unwrap(),
                clocks: ClockValues::new(layout, totals).unwrap(),
                definition: Definition(Identifier::parse("test:block").unwrap()),
            };
            let facts = LootFacts {
                set: ParamSet::default(),
                origin: None,
                this: None,
                interacting: None,
                target: None,
                attacker: None,
                direct_attacker: None,
                last_damage_player: None,
                damage: None,
                tool: None,
                tool_extra: None,
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                enchantment_active: None,
                container: None,
                luck: 0.0,
            };
            let mut effects = NoEffects;
            let mut cx = LootCx {
                ops: LootOps {
                    facts: &facts,
                    reads: &reads,
                    items: &caps,
                    dynamic: None,
                    effects: &mut effects,
                },
                stream,
            };
            run(&self.loot, &mut cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::loot_fixture::LootFixture;
    use super::*;
    use crate::{containers::FurnaceKind, items::Items};
    use serde_json::json;
    use sunrise_core::random::{LegacyRandom, RandomSource};
    use sunrise_world::loot::bind::NamedFamily;

    pub(super) fn tick(
        furnace: &mut Furnace,
        context: &LoopContext,
        recipes: &Recipes,
        items: &Items,
        loot: &LootFixture,
        drops: &mut Vec<ItemStack>,
        remainder: &dyn Fn(&ItemStack) -> Option<ItemStack>,
    ) -> Option<bool> {
        let was_lit = furnace.count_down_burn();
        let plan = loot.with_cx(&mut LegacyRandom::new(0), |generation, cx| {
            furnace.prepare_tick(context, recipes, items, was_lit, |fuel| {
                stack_fuel_values(generation, fuel, cx)
            })
        });
        plan.apply(furnace, drops, remainder).lit
    }
    use std::{collections::HashMap, fs};
    use sunrise_world::loot::PackOverlay;

    #[test]
    fn a_furnace_is_idle_only_while_its_tick_changes_nothing() {
        let stack = |id: &str| Some(ItemStack::new(id, 1));
        let furnace = |input, fuel, lit_remaining, cooking_timer| Furnace {
            kind: FurnaceKind::Furnace,
            items: [input, fuel, stack("minecraft:iron_ingot")],
            lit_remaining,
            lit_total: 0,
            cooking_timer,
            cooking_total: 200,
            speed: 1.0,
            recipes_used: HashMap::new(),
        };
        assert!(furnace(None, None, 0, 0).idle());
        assert!(furnace(stack("minecraft:iron_ore"), None, 0, 0).idle());
        assert!(furnace(None, stack("minecraft:coal"), 0, 0).idle());
        assert!(!furnace(stack("minecraft:iron_ore"), stack("minecraft:coal"), 0, 0).idle());
        assert!(!furnace(None, None, 1, 0).idle());
        assert!(!furnace(stack("minecraft:iron_ore"), None, 0, 5).idle());
    }

    /// A data root holding one recipe, `test:ore` into `test:ingot`, and an item table
    /// with two fuels: `test:coal` (no remainder) and `test:cell` (a content mod's item
    /// that leaves `test:husk`). The folder is gone when this returns.
    pub(super) fn data(name: &str) -> (Items, Recipes, LootFixture) {
        let root =
            std::env::temp_dir().join(format!("sunrise-furnace-{name}-{}", std::process::id(),));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        fs::write(
            root.join("data/minecraft/recipe/test_ingot.json"),
            br#"{"type":"minecraft:smelting","ingredient":"test:ore","result":{"id":"test:ingot"}}"#,
        )
        .unwrap();
        let stackable = json!({"minecraft:max_stack_size": 64});
        let fuel_component = json!({
            "minecraft:max_stack_size": 64,
            "minecraft:cooking_fuel": {"burn_time": 200, "speed_multiplier": 1.0}
        });
        let table = json!({
            "test:ore": stackable,
            "test:ingot": stackable,
            "test:coal": fuel_component,
            "test:cell": fuel_component,
            "test:husk": stackable,
        });
        fs::write(root.join("items.json"), table.to_string()).unwrap();
        fs::write(
            root.join(sunrise_items::items::MOD_CRAFT_REMAINDERS),
            r#"{"test:cell": "test:husk"}"#,
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        (items, recipes, LootFixture::new(&[]))
    }

    #[test]
    fn loaded_totals_survive_until_actual_completion() {
        let (items, recipes, loot) = data("loaded-total");
        let context = crate::test_resources::server_loop_context();
        assert_eq!(
            recipes
                .cook(
                    context,
                    FurnaceKind::Furnace.recipe_type(),
                    &ItemStack::new("test:ore", 3)
                )
                .unwrap()
                .time,
            200
        );
        // Fresh Java's five-case Game fixture independently admits the loaded
        // zero (including a missing saved field), five and normal totals.
        for (total, timer, completion) in [(0, 0, 1), (5, 0, 5), (200, 0, 200), (5, 1, 4)] {
            let mut f = Furnace {
                kind: FurnaceKind::Furnace,
                items: [Some(ItemStack::new("test:ore", 3)), None, None],
                lit_remaining: 20,
                lit_total: 20,
                cooking_timer: timer,
                cooking_total: total,
                speed: 1.0,
                recipes_used: HashMap::new(),
            };
            for elapsed in 1..=6 {
                let mut drops = Vec::new();
                assert!(!f.idle());
                assert_eq!(
                    tick(&mut f, context, &recipes, &items, &loot, &mut drops, &|s| {
                        crate::crafting::CraftingRemainder::crafting_remainder(&items, s)
                    }),
                    None
                );
                assert!(drops.is_empty());
                assert_eq!((f.lit_remaining, f.lit_total), (20 - elapsed, 20));
                assert!(f.items[1].is_none());
                let complete = elapsed >= completion;
                assert_eq!(
                    f.items[0].as_ref().unwrap().count,
                    if complete { 2 } else { 3 },
                    "loaded {total}/{timer}, tick {elapsed}"
                );
                assert_eq!(
                    f.items[2].as_ref().map(|s| (&*s.item, s.count)),
                    if complete {
                        Some(("test:ingot", 1))
                    } else {
                        None
                    }
                );
                assert_eq!(f.cooking_total, if complete { 200 } else { total });
                assert_eq!(
                    f.cooking_timer,
                    if complete {
                        elapsed - completion
                    } else {
                        timer + elapsed
                    }
                );
            }
            // A changed input still goes through setItem's independent reset.
            f.set_input(context, &recipes, Some(ItemStack::new("test:ingot", 1)));
            assert_eq!((f.cooking_timer, f.cooking_total), (0, 200));
        }
    }

    #[test]
    fn cooking_requires_output_components_and_capacity() {
        let (items, recipes, loot) = data("output-components");
        let context = crate::test_resources::server_loop_context();
        let mut different = ItemStack::new("test:ingot", 1);
        different.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("Cold".into()));
        for (output, eligible) in [
            (Some(different), false),
            (None, true),
            (Some(ItemStack::new("test:ingot", 1)), true),
            (Some(ItemStack::new("test:ingot", 64)), false),
            (Some(ItemStack::new("test:ingot", 63)), true),
        ] {
            let before = output.clone();
            let mut f = Furnace {
                kind: FurnaceKind::Furnace,
                items: [
                    Some(ItemStack::new("test:ore", 3)),
                    Some(ItemStack::new("test:coal", 1)),
                    output,
                ],
                lit_remaining: 0,
                lit_total: 0,
                cooking_timer: 0,
                cooking_total: 200,
                speed: 1.0,
                recipes_used: HashMap::new(),
            };
            let recipe = recipes
                .cook(context, f.kind.recipe_type(), f.items[0].as_ref().unwrap())
                .unwrap();
            assert_eq!(
                (&*recipe.result.item, recipe.result.count, recipe.time),
                ("test:ingot", 1, 200)
            );
            let mut drops = Vec::new();
            assert_eq!(
                tick(&mut f, context, &recipes, &items, &loot, &mut drops, &|s| {
                    crate::crafting::CraftingRemainder::crafting_remainder(&items, s)
                }),
                eligible.then_some(true),
                "output {before:?}"
            );
            assert!(drops.is_empty());
            if eligible {
                assert!(f.items[1].is_none());
                for _ in 1..200 {
                    tick(&mut f, context, &recipes, &items, &loot, &mut drops, &|s| {
                        crate::crafting::CraftingRemainder::crafting_remainder(&items, s)
                    });
                }
                assert_eq!(f.items[0].as_ref().unwrap().count, 2);
                assert_eq!(
                    f.items[2].as_ref().unwrap().count,
                    before.as_ref().map_or(0, |s| s.count) + 1
                );
            } else {
                assert_eq!(f.items[0].as_ref().unwrap().count, 3);
                assert_eq!(f.items[1].as_ref().unwrap().count, 1);
                assert_eq!(f.items[2], before);
                assert_eq!((f.lit_remaining, f.cooking_timer), (0, 0));
            }
        }
    }

    /// The furnace sleeps while `idle`, so its tick must change nothing then: run the
    /// real tick on every idle case and compare, and check a furnace that can smelt
    /// isn't idle and does change.
    #[test]
    fn an_idle_furnace_tick_changes_nothing() {
        let (items, recipes, loot) = data("idle");
        let stack = |id: &str| Some(ItemStack::new(id, 1));
        let furnace = |input, fuel, output| Furnace {
            kind: FurnaceKind::Furnace,
            items: [input, fuel, output],
            lit_remaining: 0,
            lit_total: 0,
            cooking_timer: 0,
            cooking_total: 200,
            speed: 1.0,
            recipes_used: HashMap::new(),
        };
        let idle = [
            furnace(None, None, None),
            furnace(stack("test:ore"), None, None),
            furnace(None, stack("test:coal"), None),
            furnace(None, None, stack("test:ingot")),
            furnace(stack("test:ingot"), None, stack("test:ingot")),
        ];
        for before in idle {
            assert!(before.idle(), "{before:?}");
            let mut after = before.clone();
            let mut drops = Vec::new();
            let lit = tick(
                &mut after,
                crate::test_resources::server_loop_context(),
                &recipes,
                &items,
                &loot,
                &mut drops,
                &|s| crate::crafting::CraftingRemainder::crafting_remainder(&items, s),
            );
            assert_eq!(lit, None, "{before:?}");
            assert!(drops.is_empty(), "{before:?}");
            assert_eq!(format!("{after:?}"), format!("{before:?}"));
        }
        let mut busy = furnace(stack("test:ore"), stack("test:coal"), None);
        assert!(!busy.idle());
        let before = format!("{busy:?}");
        assert_eq!(
            tick(
                &mut busy,
                crate::test_resources::server_loop_context(),
                &recipes,
                &items,
                &loot,
                &mut Vec::new(),
                &|s| crate::crafting::CraftingRemainder::crafting_remainder(&items, s),
            ),
            Some(true)
        );
        assert_ne!(format!("{busy:?}"), before);
    }

    /// A furnace with `fuel` x `count` burning `test:ore` into `test:ingot` ([`data`]).
    fn burn(fuel: &str, count: u32) -> (Furnace, Vec<ItemStack>) {
        let (items, recipes, loot) = data(&format!("remainder-{}-{count}", fuel.replace(':', "-")));
        let mut furnace = Furnace {
            kind: FurnaceKind::Furnace,
            items: [
                Some(ItemStack::new("test:ore", 1)),
                Some(ItemStack::new(fuel, count)),
                None,
            ],
            lit_remaining: 0,
            lit_total: 0,
            cooking_timer: 0,
            cooking_total: 0,
            speed: 1.0,
            recipes_used: HashMap::new(),
        };
        let mut drops = Vec::new();
        let lit = tick(
            &mut furnace,
            crate::test_resources::server_loop_context(),
            &recipes,
            &items,
            &loot,
            &mut drops,
            &|s| crate::crafting::CraftingRemainder::crafting_remainder(&items, s),
        );
        assert_eq!(lit, Some(true), "the fuel lit the furnace");
        (furnace, drops)
    }

    fn fuel_slot(furnace: &Furnace) -> Option<(&str, u32)> {
        furnace.items[1].as_ref().map(|s| (&*s.item, s.count))
    }

    /// `AbstractFurnaceBlockEntity.consumeFuel`: the last of a fuel with a remainder
    /// leaves it in the fuel slot.
    #[test]
    fn the_last_fuel_leaves_its_remainder_in_the_slot() {
        let (furnace, drops) = burn("test:cell", 1);
        assert_eq!(fuel_slot(&furnace), Some(("test:husk", 1)));
        assert!(drops.is_empty());
    }

    /// With more of the fuel left, the remainder is dropped at the furnace.
    #[test]
    fn a_fuel_still_in_the_stack_drops_its_remainder() {
        let (furnace, drops) = burn("test:cell", 3);
        assert_eq!(fuel_slot(&furnace), Some(("test:cell", 2)));
        assert_eq!(drops, vec![ItemStack::new("test:husk", 1)]);
    }

    /// A fuel without a remainder leaves nothing.
    #[test]
    fn a_fuel_without_a_remainder_leaves_nothing() {
        let (furnace, drops) = burn("test:coal", 1);
        assert_eq!(fuel_slot(&furnace), None);
        assert!(drops.is_empty());
        let (furnace, drops) = burn("test:coal", 2);
        assert_eq!(fuel_slot(&furnace), Some(("test:coal", 1)));
        assert!(drops.is_empty());
    }

    fn referenced_fuel() -> LootFixture {
        LootFixture::new(&[
            (
                NamedFamily::Predicate,
                "test:always",
                json!({"type": "minecraft:random_chance", "chance": 1.0}),
            ),
            (
                NamedFamily::IntProvider,
                "test:burn",
                json!({"type": "minecraft:conditional", "condition": "test:always", "on_true": 300, "on_false": 50}),
            ),
            (
                NamedFamily::FloatProvider,
                "test:speed",
                json!({"type": "minecraft:conditional", "condition": "test:always", "on_true": 2.0, "on_false": 0.5}),
            ),
            (
                NamedFamily::CookingFuel,
                "test:fuel",
                json!({"burn_time": "test:burn", "speed_multiplier": "test:speed"}),
            ),
        ])
    }

    /// PR-1: `cooking_fuel` with a nested reference predicate on a `&mut dyn RollRandom` pass loan.
    #[test]
    fn a_named_fuel_resolves_its_nested_predicate_on_the_pass_loan() {
        let loot = referenced_fuel();
        let mut pass = LegacyRandom::new(7);
        let values = loot.with_cx(&mut pass, |generation, cx| {
            let fuel = generation
                .cooking_fuel_id(&Identifier::parse("test:fuel").unwrap())
                .unwrap();
            named_fuel_values(generation, fuel, cx)
        });
        assert_eq!(values, (300, 2.0));
        let mut expected = LegacyRandom::new(7);
        RandomSource::next_float(&mut expected);
        RandomSource::next_float(&mut expected);
        assert_eq!(
            RandomSource::next_long(&mut pass),
            RandomSource::next_long(&mut expected)
        );
    }

    #[test]
    fn a_stack_fuel_resolves_references_and_defaults_what_it_cannot_find() {
        let loot = referenced_fuel();
        let fuel = |burn: &str, speed: &str| CookingFuel {
            burn_time: Resolvable::Reference(burn.into()),
            speed_multiplier: Resolvable::Reference(speed.into()),
        };
        let resolve = |fuel: &CookingFuel| {
            loot.with_cx(&mut LegacyRandom::new(7), |generation, cx| {
                stack_fuel_values(generation, fuel, cx)
            })
        };
        assert_eq!(resolve(&fuel("test:burn", "test:speed")), (300, 2.0));
        assert_eq!(resolve(&fuel("test:missing", "test:missing")), (0, 1.0));
        let constants = CookingFuel {
            burn_time: Resolvable::Constant(1600),
            speed_multiplier: Resolvable::Constant(0.5),
        };
        assert_eq!(resolve(&constants), (1600, 0.5));
    }
}

#[cfg(test)]
mod crafting_remainder_tests {
    use super::tests::tick;
    use super::*;
    // A five-use tool: using it at damage four breaks it.
    fn worn(stack: &ItemStack) -> Option<ItemStack> {
        (stack.damage < 4).then(|| ItemStack {
            count: 1,
            damage: stack.damage + 1,
            ..stack.clone()
        })
    }
    #[test]
    fn crafting_remainder_preserves_cell_and_uses_current_damage() {
        let (_, recipes, _) = super::tests::data("stack-remainder");
        for (size, cell) in [(3, 4), (2, 3)] {
            let mut grid = vec![None; size * size];
            grid[cell] = Some(ItemStack {
                damage: 2,
                ..ItemStack::new("test:cell", 1)
            });
            let first = recipes.remainders(
                crate::test_resources::server_loop_context(),
                "missing",
                &grid,
                size,
                &worn,
            );
            assert_eq!(
                first[cell].as_ref().map(|s| (s.damage, s.count)),
                Some((3, 1))
            );
            assert_eq!(first.iter().flatten().count(), 1);
            let second = recipes.remainders(
                crate::test_resources::server_loop_context(),
                "missing",
                &first,
                size,
                &worn,
            );
            assert_eq!(
                second[cell].as_ref().map(|s| (s.damage, s.count)),
                Some((4, 1))
            );
            assert!(
                recipes
                    .remainders(
                        crate::test_resources::server_loop_context(),
                        "missing",
                        &second,
                        size,
                        &worn
                    )
                    .iter()
                    .all(Option::is_none)
            );
        }
    }
    #[test]
    fn crafting_remainder_fuel_and_crafting_agree() {
        let (items, recipes, loot) = super::tests::data("stack-remainder-fuel");
        let stack = ItemStack {
            damage: 2,
            ..ItemStack::new("test:cell", 1)
        };
        let grid = [Some(stack.clone()), None, None, None];
        let crafted = recipes.remainders(
            crate::test_resources::server_loop_context(),
            "missing",
            &grid,
            2,
            &worn,
        );
        let mut furnace = crate::containers::Furnace {
            kind: crate::containers::FurnaceKind::Furnace,
            items: [Some(ItemStack::new("test:ore", 1)), Some(stack), None],
            lit_remaining: 0,
            lit_total: 0,
            cooking_timer: 0,
            cooking_total: 0,
            speed: 1.0,
            recipes_used: Default::default(),
        };
        let mut drops = Vec::new();
        tick(
            &mut furnace,
            crate::test_resources::server_loop_context(),
            &recipes,
            &items,
            &loot,
            &mut drops,
            &worn,
        );
        assert_eq!(furnace.items[1], crafted[0]);
        assert_eq!(
            furnace.items[1].as_ref().map(|s| (s.damage, s.count)),
            Some((3, 1))
        );
        assert!(drops.is_empty());
    }
}
