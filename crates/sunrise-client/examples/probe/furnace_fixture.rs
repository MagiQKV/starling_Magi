//! Furnace parity (tools/test_furnace_parity.py): reads "furnace KIND TICKS
//! INPUT FUEL OUTPUT TIMER TOTAL LIT LITTOTAL SPEED CHANGE_AT NEW_INPUT"
//! lines, runs the furnace model and prints the slots, timers, LIT state,
//! RecipesUsed counts and each used recipe's experience.
//!
//! The first input line is `#resources RESOURCES`; usage: furnace_fixture INPUT OUTPUT
use serde_json::Value;
use std::{collections::HashMap, fmt::Write as _, fs};
use sunrise_client::{
    crafting::Recipes,
    furnace::{FurnaceCooking, stack_fuel_values},
    item_data::{canon_stack, parse_stack},
    items::Items,
    save::block_entity_encode::{DataFields, data_with},
};
use sunrise_client_render::{
    chunk::block_entity::{BlockEntity, Furnace, FurnaceKind},
    providers::Providers,
};
use sunrise_core::{
    geometry::Vec3,
    identifier::Identifier,
    nbt::{Compound, Tag},
    position::BlockPos,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
use sunrise_world::proof::k_p1::ProofEffects;
use sunrise_world::{
    chunk::BlockState,
    loot::{
        PackOverlay,
        access::{
            BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue,
            HolderSetRef, LevelFacts, LootBlockDefinition, LootCx, LootFacts, LootLevelReads,
            LootNbtRead, LootOps, LootParam, ParamSet, WeatherFacts,
        },
        bind::{GenerationSources, LootGeneration, LootRegistry, NamedFamily, NamedValues},
        kinds::RegistryKind,
        load_predicates,
    },
    rows::{BlockRow, RegistryRows, RowRegistry},
};

/// The item and block rows the furnace contexts are bound against.
struct Rows(TagGeneration);

impl Rows {
    fn of(items: &Items) -> sunrise_client::Result<Self> {
        let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
        blocks.sort_unstable();
        let item_ids: Vec<&str> = items.registry_order.iter().map(|id| &**id).collect();
        let parse = |ids: &[&str]| {
            ids.iter()
                .map(|id| Identifier::parse(id))
                .collect::<Result<Vec<_>, _>>()
        };
        let sources = TagSources {
            item: RegistrySource {
                ids: parse(&item_ids)?,
                tags: Vec::new(),
            },
            block: RegistrySource {
                ids: parse(&blocks)?,
                tags: Vec::new(),
            },
            ..Default::default()
        };
        let rows = blocks
            .iter()
            .zip(0..)
            .map(|(id, row)| (RowRegistry::BLOCK, *id, row))
            .chain(
                item_ids
                    .iter()
                    .zip(0..)
                    .map(|(id, row)| (RowRegistry::ITEM, *id, row)),
            );
        Ok(Self(TagGeneration::bind_with_rows(rows, &sources)))
    }

    /// The named predicates and providers of one data generation, bound against these rows.
    fn bind(
        &self,
        predicates: &HashMap<String, Value>,
        providers: &Providers,
    ) -> sunrise_client::Result<LootGeneration> {
        let mut named = NamedValues::default();
        for (id, predicate) in predicates {
            named.insert(
                NamedFamily::Predicate,
                &Identifier::parse(id)?,
                predicate.clone(),
            );
        }
        providers.insert_into(&mut named);
        Ok(LootGeneration::bind(&named, self)?)
    }
}

impl GenerationSources for Rows {
    fn rows(&self) -> &dyn RegistryRows {
        &self.0
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

/// The furnace block's `StateDefinition`.
struct FurnaceDefinition(Identifier);

impl LootBlockDefinition for FurnaceDefinition {
    fn id(&self) -> &Identifier {
        &self.0
    }
    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        match name {
            "facing" => Some(BlockPropertyKind::Enum {
                values: &["north", "south", "west", "east"],
            }),
            "lit" => Some(BlockPropertyKind::Boolean),
            _ => None,
        }
    }
}

struct SavedBlockEntity(Compound);

impl LootNbtRead for SavedBlockEntity {
    fn compound(&self) -> &Compound {
        &self.0
    }
}

/// A level that is one furnace block: every position reads it, and it has no weather, biome, storage or score.
struct FurnaceLevel<'a> {
    id: &'a Identifier,
    clocks: &'a ClockValues,
    block: BlockFacts<'a>,
}

impl LootLevelReads for FurnaceLevel<'_> {
    fn level(&self) -> LevelFacts<'_> {
        LevelFacts {
            id: self.id,
            game_time: 0,
            day_time: 0,
        }
    }
    fn clocks(&self) -> &ClockValues {
        self.clocks
    }
    fn weather(&self) -> WeatherFacts {
        WeatherFacts::default()
    }
    fn block(&self, _: BlockPos) -> BlockFacts<'_> {
        self.block
    }
    fn biome_in(&self, _: BlockPos, _: HolderSetRef) -> bool {
        false
    }
    fn env(&self, _: EnvAttr, _: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }
    fn storage(&self, _: &Identifier) -> Option<&dyn LootNbtRead> {
        None
    }
    fn score(&self, _: &str, _: &str) -> Option<i32> {
        None
    }
}

pub fn main() -> sunrise_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let input = fs::read_to_string(args.get(1).ok_or("missing INPUT")?)?;
    let root = input
        .lines()
        .find_map(|line| line.strip_prefix("#resources "))
        .map(std::path::PathBuf::from)
        .ok_or("no #resources line")?;
    let defaults = sunrise_world::item_defaults::read(&root)?;
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults)?;
    let recipes = Recipes::load(
        &root,
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )?;
    let predicates = load_predicates(&root, &PackOverlay::NONE)?;
    let rows = Rows::of(&items)?;
    let generation = rows.bind(&predicates, &Providers::load(&root))?;
    let fixture_generation = rows.bind(
        &predicates,
        &Providers::load(&std::path::Path::new(&args[1]).with_file_name("fixture-pack")),
    )?;
    let level_id = Identifier::parse("minecraft:overworld")?;
    let layout = ClockLayout::builtin();
    let totals: std::sync::Arc<[i64]> = layout.ids().map(|_| 0).collect();
    let clocks = ClockValues::new(layout, totals).map_err(|error| format!("{error:?}"))?;
    let registries = ItemRegistries::bind(&rows.0);
    let caps = ItemCaps::new(&items, &registries);
    let mut out = String::new();
    for (n, line) in input
        .lines()
        .filter(|line| !line.starts_with('#'))
        .enumerate()
    {
        let f: Vec<&str> = line.split(' ').collect();
        let kind = match f[1] {
            "furnace" => FurnaceKind::Furnace,
            "blast_furnace" => FurnaceKind::BlastFurnace,
            "smoker" => FurnaceKind::Smoker,
            _ => return Err("unknown furnace kind".into()),
        };
        let generation = if f.get(13) == Some(&"fixture") {
            &fixture_generation
        } else {
            &generation
        };
        let ticks: u32 = f[2].parse()?;
        let mut items3 = [None, None, None];
        for i in 0..3 {
            items3[i] = parse_stack(f[3 + i])?;
        }
        let mut furnace = Furnace {
            kind,
            items: items3,
            lit_remaining: f[8].parse()?,
            lit_total: f[9].parse()?,
            cooking_timer: f[6].parse()?,
            cooking_total: f[7].parse()?,
            speed: f[10].parse()?,
            recipes_used: HashMap::new(),
        };
        let change_at: i32 = f[11].parse()?;
        let new_input = parse_stack(f[12])?;
        let mut lit_state = false;
        let mut state = BlockState {
            name: format!("minecraft:{}", f[1]),
            properties: Default::default(),
        };
        let block_id = Identifier::parse(&state.name)?;
        let block_row = BlockRow(
            rows.0
                .row(RowRegistry::BLOCK, &block_id)
                .ok_or("unknown furnace block")?,
        );
        let definition = FurnaceDefinition(block_id);
        state.properties.insert("facing".into(), "north".into());
        state.properties.insert("lit".into(), "false".into());
        let mut random = LevelRandom::for_level(LegacyRandom::new(0));
        let mut drops = Vec::new();
        for t in 0..ticks {
            if t as i32 == change_at {
                furnace.set_input(
                    crate::test_resources::server_loop_context(),
                    &recipes,
                    new_input.clone(),
                );
            }
            let was_lit = furnace.count_down_burn();
            let plan = furnace.prepare_tick(
                crate::test_resources::server_loop_context(),
                &recipes,
                &items,
                was_lit,
                |fuel| {
                    let Tag::Compound(saved) = data_with(
                        (0, 0, 0),
                        &BlockEntity::Furnace(furnace.clone()),
                        &state.name,
                        DataFields::default(),
                        &items,
                        |_| None,
                    ) else {
                        unreachable!("a block entity saves a compound")
                    };
                    let entity = SavedBlockEntity(saved);
                    let properties: Vec<(&str, &str)> = state
                        .properties
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str()))
                        .collect();
                    let block = BlockFacts {
                        block: block_row,
                        properties: &properties,
                        definition: &definition,
                        entity: Some(&entity),
                    };
                    let reads = FurnaceLevel {
                        id: &level_id,
                        clocks: &clocks,
                        block,
                    };
                    let facts = LootFacts {
                        set: ParamSet::default()
                            .with(LootParam::Origin)
                            .with(LootParam::BlockState)
                            .with(LootParam::BlockEntity),
                        origin: Some(Vec3::new(0.5, 0.5, 0.5)),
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
                        block: Some(block),
                        enchantment_level: None,
                        enchantment_active: None,
                        container: None,
                        luck: 0.0,
                    };
                    let mut effects = ProofEffects::default();
                    let mut cx = LootCx {
                        ops: LootOps {
                            facts: &facts,
                            reads: &reads,
                            items: &caps,
                            dynamic: None,
                            effects: &mut effects,
                        },
                        stream: &mut random,
                    };
                    stack_fuel_values(generation, fuel, &mut cx)
                },
            );
            if let Some(lit) = plan
                .apply(&mut furnace, &mut drops, |s| {
                    sunrise_client::crafting::CraftingRemainder::crafting_remainder(&items, s)
                })
                .lit
            {
                lit_state = lit;
                state.properties.insert("lit".into(), lit.to_string());
            }
        }
        if change_at == ticks as i32 {
            furnace.set_input(
                crate::test_resources::server_loop_context(),
                &recipes,
                new_input.clone(),
            );
        }
        write!(out, "{n} kind={} ", f[1])?;
        for i in 0..3 {
            write!(
                out,
                "s{i}={} ",
                canon_stack(furnace.items[i].as_ref(), &items)
            )?;
        }
        write!(
            out,
            "timer={} total={} lit={} littotal={} speed={:08x} state={lit_state} used=",
            furnace.cooking_timer,
            furnace.cooking_total,
            furnace.lit_remaining,
            furnace.lit_total,
            furnace.speed.to_bits()
        )?;
        let mut ids: Vec<&String> = furnace.recipes_used.keys().collect();
        ids.sort();
        for (i, id) in ids.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write!(out, "{id}={}", furnace.recipes_used[*id])?;
        }
        out.push_str(" xp=");
        for (i, id) in ids.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write!(out, "{id}={:08x}", recipes.cooking_experience(id).to_bits())?;
        }
        if f.get(14) == Some(&"rng") {
            write!(out, " rng={}", random.next_int())?;
        }
        writeln!(out)?;
    }
    fs::write(args.get(2).ok_or("missing OUTPUT")?, out)?;
    Ok(())
}
