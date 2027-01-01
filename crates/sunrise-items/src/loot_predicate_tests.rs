//! `Registries.PREDICATE` for block loot tables: a pack replaces `minecraft:tool/can_silk_touch` and adds its own predicate ids.
use crate::items::{ItemStack, Items};
use crate::loot_caps::{ItemCaps, ItemRegistries};
use serde_json::Value;
use std::fs;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::Compound;
use sunrise_core::position::BlockPos;
use sunrise_core::random::LegacyRandom;
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_world::loot::PackOverlay;
use sunrise_world::loot::access::{
    BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef,
    LevelFacts, LootBlockDefinition, LootEffects, LootError, LootFacts, LootLevelReads,
    LootNbtRead, LootOps, LootStreams, MapId, MapSpec, ParamSet, WeatherFacts,
};
use sunrise_world::loot::kinds::RegistryKind;
use sunrise_world::loot::roll_random::RollRandom;
use sunrise_world::loot::{LootAbilityTool, LootToolAccess};
use sunrise_world::loot::{MAX_BONUS_ROLLS, bounded_luck};
use sunrise_world::loot::{bind, eval};
use sunrise_world::registry::{BlockRegistry, BlockStateId};
use sunrise_world::rows::{BlockRow, RegistryRows, RowRegistry};

/// A block table whose first two branches name predicates by id: vanilla's silk touch one and a pack's own.
const TABLE: &str = r#"{"type":"minecraft:block","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:alternatives","children":[
        {"type":"minecraft:item","condition":"minecraft:tool/can_silk_touch","name":"minecraft:diamond"},
        {"type":"minecraft:item","condition":"mypack:my_silk","name":"minecraft:emerald"},
        {"type":"minecraft:item","condition":{"type":"minecraft:survives_explosion"},"name":"minecraft:cobblestone"}]}]}],
    "random_sequence":"minecraft:blocks/stone"}"#;

const ITEMS: &str = r#"{"minecraft:diamond":{},"minecraft:emerald":{},"minecraft:cobblestone":{},
    "minecraft:diamond_pickaxe":{},"minecraft:golden_pickaxe":{},"minecraft:stick":{},"minecraft:shears":{}}"#;

fn match_tool(items: &str) -> Vec<u8> {
    format!(r#"{{"type":"minecraft:match_tool","predicate":{{"items":"{items}"}}}}"#).into_bytes()
}

/// One item registry generation: every id's row is its position, answering both the bind and the roll.
pub(crate) struct Rows(TagGeneration);

impl Rows {
    pub(crate) fn of<'a>(items: impl IntoIterator<Item = &'a str>) -> Self {
        let ids: Vec<&str> = items.into_iter().collect();
        let sources = TagSources {
            item: RegistrySource {
                ids: ids
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id"))
                    .collect(),
                tags: Vec::new(),
            },
            ..TagSources::default()
        };
        let rows = ids
            .iter()
            .enumerate()
            .map(|(row, id)| (RowRegistry::ITEM, *id, row as u32));
        Self(TagGeneration::bind_with_rows(rows, &sources))
    }

    pub(crate) fn of_items(items: &Items) -> Self {
        Self::of(items.registry_order.iter().map(|id| &**id))
    }

    fn registries(&self) -> ItemRegistries<'_> {
        ItemRegistries::bind(&self.0)
    }
}

impl bind::GenerationSources for Rows {
    fn rows(&self) -> &dyn RegistryRows {
        &self.0
    }

    fn has_entry(&self, _registry: RegistryKind, _id: &Identifier) -> bool {
        true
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

    fn registered(&self) -> Option<&dyn bind::LootRegistry> {
        None
    }
}

pub(crate) struct Nbt(pub(crate) Compound);

impl LootNbtRead for Nbt {
    fn compound(&self) -> &Compound {
        &self.0
    }
}

struct StoneDefinition(Identifier);

impl LootBlockDefinition for StoneDefinition {
    fn id(&self) -> &Identifier {
        &self.0
    }

    fn property(&self, _name: &str) -> Option<BlockPropertyKind<'_>> {
        None
    }
}

pub(crate) struct StubReads {
    clocks: ClockValues,
    level: Identifier,
    stone: StoneDefinition,
    pub(crate) storage: Vec<(Identifier, Nbt)>,
}

impl StubReads {
    pub(crate) fn new() -> Self {
        let layout = ClockLayout::builtin();
        let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
        Self {
            clocks: ClockValues::new(layout, totals).expect("builtin clock layout"),
            level: Identifier::parse("minecraft:overworld").expect("valid overworld id"),
            stone: StoneDefinition(Identifier::parse("minecraft:stone").expect("valid stone id")),
            storage: Vec::new(),
        }
    }
}

impl LootLevelReads for StubReads {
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
            definition: &self.stone,
            entity: None,
        }
    }

    fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
        false
    }

    fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }

    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead> {
        self.storage
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, nbt)| nbt as &dyn LootNbtRead)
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
        Err(LootError::Effect("no maps in item loot tests".into()))
    }
}

/// A roll's facts with nothing in context.
pub(crate) fn blank_facts<'a>() -> LootFacts<'a> {
    LootFacts {
        set: ParamSet(0),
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
    }
}

fn run(
    generation: &bind::LootGeneration,
    table: sunrise_world::loot::tree::TableId,
    items: &Items,
    rows: &Rows,
    reads: &StubReads,
    facts: &LootFacts<'_>,
    random: &mut dyn RollRandom,
) -> Result<Vec<ItemStack>, LootError> {
    let registries = rows.registries();
    let caps = ItemCaps::new(items, &registries);
    let mut effects = NoEffects;
    let ops = LootOps {
        facts,
        reads,
        items: &caps,
        dynamic: None,
        effects: &mut effects,
    };
    eval::roll_root(generation, table, LootStreams::Given(random), ops).map(|root| root.stacks)
}

/// Rolls the bound table `id` of `items` on `random`.
pub(crate) fn roll_named(
    items: &Items,
    rows: &Rows,
    reads: &StubReads,
    facts: &LootFacts<'_>,
    id: &str,
    random: &mut dyn RollRandom,
) -> Result<Vec<ItemStack>, LootError> {
    let generation = items.loot_generation();
    let table = generation
        .table_id(&Identifier::parse(id).expect("valid table id"))
        .expect("table is bound");
    run(generation, table, items, rows, reads, facts, random)
}

/// Binds `table` over the generation of `items` as a command argument would, then rolls it on `random`.
pub(crate) fn roll_inline(
    items: &Items,
    rows: &Rows,
    reads: &StubReads,
    facts: &LootFacts<'_>,
    table: &Value,
    random: &mut dyn RollRandom,
) -> Result<Vec<ItemStack>, LootError> {
    let node = items
        .loot_generation()
        .bind_inline(bind::InlineKind::Table, table, rows, "table")
        .expect("inline table binds");
    let bind::InlineRoot::Table(root) = node.root else {
        unreachable!("a table binds to a table root")
    };
    run(&node.generation, root, items, rows, reads, facts, random)
}

/// One block-table roll of `state` with `held` through the K-P1 root `Items` uses for block drops.
fn block_drops(
    items: &Items,
    registry: &BlockRegistry,
    state: BlockStateId,
    held: Option<&ItemStack>,
) -> Vec<String> {
    let Some(table) = items.block_loot_table(registry, state) else {
        return Vec::new();
    };
    let facts = LootFacts {
        tool: held.map(|stack| stack as &dyn LootToolAccess),
        tool_extra: held.map(|stack| stack as &dyn LootAbilityTool),
        ..blank_facts()
    };
    let rows = Rows::of_items(items);
    let mut random = LegacyRandom::new(7);
    roll_named(items, &rows, &StubReads::new(), &facts, &table, &mut random)
        .expect("block table rolls")
        .into_iter()
        .map(|stack| stack.item.to_string())
        .collect()
}

#[test]
fn block_tables_resolve_predicate_ids_from_the_packs() {
    let root = std::env::temp_dir().join(format!("sunrise-loot-predicates-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/blocks")).unwrap();
    fs::create_dir_all(root.join("data/minecraft/predicate/tool")).unwrap();
    fs::write(root.join("items.json"), ITEMS).unwrap();
    fs::write(
        root.join("data/minecraft/loot_table/blocks/stone.json"),
        TABLE,
    )
    .unwrap();
    // The root's own file for the built-in id: what the pack has to replace.
    fs::write(
        root.join("data/minecraft/predicate/tool/can_silk_touch.json"),
        match_tool("minecraft:diamond_pickaxe"),
    )
    .unwrap();
    // A referenced holder must also bind without packs (RegistryDataLoader).
    fs::create_dir_all(root.join("data/mypack/predicate")).unwrap();
    fs::write(
        root.join("data/mypack/predicate/my_silk.json"),
        match_tool("minecraft:golden_pickaxe"),
    )
    .unwrap();
    // The pack replaces both predicates, including the custom id with shears.
    let pack = [
        (
            "predicate/minecraft:tool/can_silk_touch".to_owned(),
            vec![match_tool("minecraft:stick")],
        ),
        (
            "predicate/mypack:my_silk".to_owned(),
            vec![match_tool("minecraft:shears")],
        ),
    ];
    let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
    let items = Items::catalog(
        &root,
        &PackOverlay {
            files: &pack,
            ..PackOverlay::default()
        },
        &defaults,
    )
    .unwrap();
    let facts = br#"{"defaults":{"minecraft:air":0,"minecraft:stone":1},
        "states":[["air",true,false,"","minecraft:air"],
                  ["stone",false,false,"","minecraft:stone"]]}"#;
    let registry = BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
    let stick = ItemStack::new("minecraft:stick", 1);
    let shears = ItemStack::new("minecraft:shears", 1);
    // The pack's stick file replaces the root's pickaxe one.
    assert_eq!(
        block_drops(&items, &registry, BlockStateId(1), Some(&pick)),
        ["minecraft:cobblestone"]
    );
    assert_eq!(
        block_drops(&items, &registry, BlockStateId(1), Some(&stick)),
        ["minecraft:diamond"]
    );
    // The pack's own id resolves, and only for the tool it names.
    assert_eq!(
        block_drops(&items, &registry, BlockStateId(1), Some(&shears)),
        ["minecraft:emerald"]
    );
    assert_eq!(
        block_drops(&items, &registry, BlockStateId(1), None),
        ["minecraft:cobblestone"]
    );
    // Without the pack the root's own predicate file is the id's content.
    let base = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    assert_eq!(
        block_drops(&base, &registry, BlockStateId(1), Some(&pick)),
        ["minecraft:diamond"]
    );
    assert_eq!(
        block_drops(&base, &registry, BlockStateId(1), Some(&stick)),
        ["minecraft:cobblestone"]
    );
    assert_eq!(
        block_drops(&base, &registry, BlockStateId(1), Some(&shears)),
        ["minecraft:cobblestone"]
    );
    fs::remove_dir_all(root).unwrap();
}

/// The game's own silk touch predicate file: stone drops itself only under Silk Touch.
#[test]
#[ignore = "daily"]
fn the_games_own_silk_touch_predicate_still_drops_stone() {
    let root = crate::prepared_test_root::prepared_root(&[&[
        "items.json",
        "facts.json",
        "block-behaviours.json",
        "data/minecraft/loot_table/blocks/stone.json",
        "data/minecraft/predicate/tool/can_silk_touch.json",
    ]]);
    let (registry, _) =
        BlockRegistry::from_facts_json_with_flags(fs::File::open(root.join("facts.json")).unwrap())
            .unwrap();
    let facts = crate::blocks::BlockFacts::load(&root, &registry).unwrap();
    let defaults = sunrise_world::item_defaults::read(&root).unwrap();
    let items = Items::load(&root, &registry, &facts, &PackOverlay::NONE, &defaults).unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
    assert_eq!(
        block_drops(&items, &registry, stone, Some(&pick)),
        ["minecraft:cobblestone"]
    );
    pick.enchant("minecraft:silk_touch", 1);
    assert_eq!(
        block_drops(&items, &registry, stone, Some(&pick)),
        ["minecraft:stone"]
    );
}

const LUCK_ITEMS: &str = r#"{"minecraft:coal":{},"minecraft:diamond":{},"minecraft:stick":{}}"#;

static NEXT_LUCK_DIR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn luck_items(nested: Option<&str>) -> (Items, Rows, std::path::PathBuf) {
    let seq = NEXT_LUCK_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "sunrise-loot-luck-{}-{seq}-{}",
        std::process::id(),
        nested.map_or(0, str::len)
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/test/loot_table")).unwrap();
    fs::write(root.join("items.json"), LUCK_ITEMS).unwrap();
    if let Some(table) = nested {
        fs::write(root.join("data/test/loot_table/nested.json"), table).unwrap();
    }
    let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let rows = Rows::of_items(&items);
    (items, rows, root)
}

type Rolled = (Vec<String>, (u64, Option<f64>));

fn roll_with_luck(items: &Items, rows: &Rows, table: &Value, luck: f32, seed: i64) -> Rolled {
    let facts = LootFacts {
        luck: bounded_luck(luck),
        ..blank_facts()
    };
    let mut random = LegacyRandom::new(seed);
    let stacks = roll_inline(items, rows, &StubReads::new(), &facts, table, &mut random).unwrap();
    (
        stacks.iter().map(|s| s.item.to_string()).collect(),
        <(u64, Option<f64>)>::from(&random),
    )
}

fn state_after_draws(seed: i64, draws: &[i32]) -> (u64, Option<f64>) {
    let mut random = LegacyRandom::new(seed);
    for bound in draws {
        random.next_int_bound(*bound).unwrap();
    }
    <(u64, Option<f64>)>::from(&random)
}

/// `LootPool.addRandomItems`: `rolls + Mth.floor(bonusRolls * luck)` rolls, so 1 + 1.5 * luck.
#[test]
fn bonus_rolls_scale_with_luck_as_vanilla() {
    let (items, rows, root) = luck_items(None);
    let table = serde_json::json!({"pools":[{"rolls":1,"bonus_rolls":1.5,
        "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    for (luck, rolls) in [
        (0.0, 1),
        (1.0, 2),
        (2.0, 4),
        (0.5, 1),
        (1.4, 3),
        (-1.0, 0),
        (-0.5, 0),
    ] {
        for seed in [0, 1, 7] {
            let (got, _) = roll_with_luck(&items, &rows, &table, luck, seed);
            assert_eq!(got.len(), rolls, "luck {luck} seed {seed}");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// Luck 0 takes the same rule: a random `bonus_rolls` is still drawn, and an entry weighing 0 or less is out of the pick.
#[test]
fn luck_zero_follows_the_same_vanilla_rule() {
    let (items, rows, root) = luck_items(None);
    let entry = serde_json::json!({"type":"minecraft:item","name":"minecraft:diamond"});
    let fixed = serde_json::json!({"pools":[{"rolls":2,"bonus_rolls":7.5,"entries":[entry]}]});
    let random_bonus = serde_json::json!({"pools":[{"rolls":2,"bonus_rolls":{"min":0.0,"max":3.0},
        "entries":[entry]}]});
    let zero_weight = serde_json::json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:coal","weight":0,"quality":9},
        {"type":"minecraft:item","name":"minecraft:stick","weight":-4},
        entry]}]});
    for seed in 0..32 {
        let (got, after) = roll_with_luck(&items, &rows, &fixed, 0.0, seed);
        assert_eq!(got.len(), 2, "seed {seed}");
        assert_eq!(after, state_after_draws(seed, &[]), "seed {seed}");
        let (got, after) = roll_with_luck(&items, &rows, &random_bonus, 0.0, seed);
        assert_eq!(got.len(), 2, "seed {seed}");
        let mut reference = LegacyRandom::new(seed);
        reference.next_float();
        assert_eq!(after, <(u64, Option<f64>)>::from(&reference), "seed {seed}");
        let (got, after) = roll_with_luck(&items, &rows, &zero_weight, 0.0, seed);
        assert_eq!(got, ["minecraft:diamond"], "seed {seed}");
        assert_eq!(after, state_after_draws(seed, &[]), "seed {seed}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// NaN is no luck; infinities and huge values roll as the bound does.
#[test]
fn non_finite_and_extreme_luck_are_bounded() {
    let (items, rows, root) = luck_items(None);
    let table = serde_json::json!({"pools":[{"rolls":1,"bonus_rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:coal","weight":3},
        {"type":"minecraft:item","name":"minecraft:diamond","weight":1,"quality":2}]}]});
    for (luck, as_luck, rolls) in [
        (f32::NAN, 0.0, 1),
        (f32::INFINITY, 1024.0, 1025),
        (f32::MAX, 1024.0, 1025),
        (f32::NEG_INFINITY, -1024.0, 0),
        (f32::MIN, -1024.0, 0),
    ] {
        let got = roll_with_luck(&items, &rows, &table, luck, 5);
        assert_eq!(got.0.len(), rolls, "luck {luck}");
        assert_eq!(
            got,
            roll_with_luck(&items, &rows, &table, as_luck, 5),
            "luck {luck}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// Luck adds at most `MAX_BONUS_ROLLS` rolls, and weights whose sum passes `i32` still pick.
#[test]
fn large_luck_neither_runs_away_nor_overflows() {
    let (items, rows, root) = luck_items(None);
    let rolls = serde_json::json!({"pools":[{"rolls":1,"bonus_rolls":1.0e9,
        "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    let (got, _) = roll_with_luck(&items, &rows, &rolls, 1024.0, 0);
    assert_eq!(got.len(), 1 + MAX_BONUS_ROLLS as usize);
    let heavy = serde_json::json!({"type":"minecraft:item","name":"minecraft:diamond",
        "weight":i32::MAX,"quality":i32::MAX});
    let weights = serde_json::json!({"pools":[{"rolls":1,"entries":[heavy, heavy, heavy]}]});
    for seed in 0..16 {
        let (got, _) = roll_with_luck(&items, &rows, &weights, 1024.0, seed);
        assert_eq!(got, ["minecraft:diamond"], "seed {seed}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// `EntryBase.getWeight`: `max(floor(weight + quality * luck), 0)`, the pick `nextInt(total)` walked down the weights.
#[test]
fn entry_quality_shifts_weights_with_luck_as_vanilla() {
    let (items, rows, root) = luck_items(None);
    let table = serde_json::json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:coal","weight":1},
        {"type":"minecraft:item","name":"minecraft:diamond","weight":1,"quality":3}]}]});
    for (luck, coal, diamond) in [
        (0.0, 1, 1),
        (1.0, 1, 4),
        (2.0, 1, 7),
        (0.5, 1, 2),
        (-0.25, 1, 0),
        (-1.0, 1, 0),
    ] {
        for seed in 0..64 {
            let (got, after) = roll_with_luck(&items, &rows, &table, luck, seed);
            if diamond == 0 {
                assert_eq!(got, ["minecraft:coal"], "luck {luck} seed {seed}");
                assert_eq!(
                    after,
                    state_after_draws(seed, &[]),
                    "luck {luck} seed {seed}"
                );
                continue;
            }
            let mut reference = LegacyRandom::new(seed);
            let pick = reference.next_int_bound(coal + diamond).unwrap();
            let expected = if pick < coal {
                "minecraft:coal"
            } else {
                "minecraft:diamond"
            };
            assert_eq!(got, [expected], "luck {luck} seed {seed}");
            assert_eq!(
                after,
                state_after_draws(seed, &[coal + diamond]),
                "luck {luck} seed {seed}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// An entry whose weight luck drives to 0 or less leaves the pick: weights 5 and 1, quality -3 on the first, luck 2 gives 0 and 1.
#[test]
fn negative_weights_clamp_to_zero_and_leave_the_pick() {
    let (items, rows, root) = luck_items(None);
    let table = serde_json::json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:coal","weight":5,"quality":-3},
        {"type":"minecraft:item","name":"minecraft:diamond","weight":1}]}]});
    for seed in 0..32 {
        let (got, after) = roll_with_luck(&items, &rows, &table, 2.0, seed);
        assert_eq!(got, ["minecraft:diamond"], "seed {seed}");
        assert_eq!(after, state_after_draws(seed, &[]), "seed {seed}");
        let (_, after) = roll_with_luck(&items, &rows, &table, 1.0, seed);
        assert_eq!(after, state_after_draws(seed, &[3]), "seed {seed}");
        let (_, after) = roll_with_luck(&items, &rows, &table, 0.0, seed);
        assert_eq!(after, state_after_draws(seed, &[6]), "seed {seed}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// A nested table's pools roll with the same luck, as `LootContext.getLuck` is the roll's.
#[test]
fn luck_reaches_a_nested_tables_pools() {
    let nested = r#"{"pools":[{"rolls":0,"bonus_rolls":2,
        "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
    let (items, rows, root) = luck_items(Some(nested));
    let table = serde_json::json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:loot_table","value":"test:nested"}]}]});
    for (luck, count) in [(0.0, 0), (1.0, 2), (3.0, 6)] {
        let (got, _) = roll_with_luck(&items, &rows, &table, luck, 3);
        assert_eq!(got.len(), count, "luck {luck}");
    }
    fs::remove_dir_all(root).unwrap();
}

const REGULAR_GOAT_HORNS: [&str; 4] = [
    "minecraft:ponder_goat_horn",
    "minecraft:sing_goat_horn",
    "minecraft:seek_goat_horn",
    "minecraft:feel_goat_horn",
];

fn write_regular_goat_horn_data(root: &std::path::Path) {
    let inst_dir = root.join("data/minecraft/instrument");
    let tag_dir = root.join("data/minecraft/tags/instrument");
    fs::create_dir_all(&inst_dir).unwrap();
    fs::create_dir_all(&tag_dir).unwrap();
    for (idx, id) in REGULAR_GOAT_HORNS.iter().enumerate() {
        let name = id.strip_prefix("minecraft:").unwrap();
        fs::write(
            inst_dir.join(format!("{name}.json")),
            format!(
                r#"{{"description":{{"translate":"instrument.minecraft.{name}"}},"range":256.0,"sound_event":"minecraft:item.goat_horn.sound.{idx}","use_duration":7.0}}"#
            ),
        )
        .unwrap();
    }
    fs::write(
        tag_dir.join("regular_goat_horns.json"),
        r#"{"values":["minecraft:ponder_goat_horn","minecraft:sing_goat_horn","minecraft:seek_goat_horn","minecraft:feel_goat_horn"]}"#,
    )
    .unwrap();
}

#[test]
fn set_instrument_tag_picks_in_vanilla_order_and_advances_rng() {
    let seq = NEXT_LUCK_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "sunrise-loot-instrument-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/test")).unwrap();
    fs::write(root.join("items.json"), r#"{"minecraft:goat_horn":{}}"#).unwrap();
    write_regular_goat_horn_data(&root);
    fs::write(
        root.join("data/minecraft/loot_table/test/horn.json"),
        r##"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:goat_horn"}],"modifier":{"type":"minecraft:set_instrument","options":"#minecraft:regular_goat_horns"}}]}"##,
    )
    .unwrap();

    let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    let facts = blank_facts();

    let mut seen = std::collections::BTreeSet::new();
    // Seeds below 4096 share their first power-of-two draw, so spread them.
    for seed in (0..64).map(|i| i << 32) {
        let mut random = LegacyRandom::new(seed);
        let stacks = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            "minecraft:test/horn",
            &mut random,
        )
        .unwrap();
        assert_eq!(stacks.len(), 1, "seed {seed}");
        assert_eq!(stacks[0].item.as_ref(), "minecraft:goat_horn");

        let mut reference = LegacyRandom::new(seed);
        let pick = reference.next_int_bound(4).unwrap() as usize;
        let expected = REGULAR_GOAT_HORNS[pick];
        let got = stacks[0]
            .data()
            .and_then(|d| d.other("minecraft:instrument"))
            .and_then(|tag| match tag {
                sunrise_core::nbt::Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            });
        assert_eq!(got.as_deref(), Some(expected), "seed {seed}");
        assert_eq!(
            crate::items::instrument_id(&stacks[0]).as_deref(),
            Some(expected),
            "seed {seed}"
        );
        assert_eq!(
            <(u64, Option<f64>)>::from(&random),
            <(u64, Option<f64>)>::from(&reference),
            "seed {seed}"
        );
        seen.insert(expected);
    }
    assert_eq!(seen.len(), REGULAR_GOAT_HORNS.len());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pillager_outpost_chest_sets_goat_horn_instruments_and_preserves_java_rng_stream() {
    let seq = NEXT_LUCK_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root =
        std::env::temp_dir().join(format!("sunrise-loot-outpost-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
    fs::create_dir_all(root.join("data/minecraft/enchantment")).unwrap();
    fs::create_dir_all(root.join("data/minecraft/tags/enchantment")).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{
            "minecraft:crossbow":{"minecraft:max_stack_size":1},
            "minecraft:wheat":{"minecraft:max_stack_size":64},
            "minecraft:potato":{"minecraft:max_stack_size":64},
            "minecraft:carrot":{"minecraft:max_stack_size":64},
            "minecraft:dark_oak_log":{"minecraft:max_stack_size":64},
            "minecraft:experience_bottle":{"minecraft:max_stack_size":64},
            "minecraft:string":{"minecraft:max_stack_size":64},
            "minecraft:arrow":{"minecraft:max_stack_size":64},
            "minecraft:tripwire_hook":{"minecraft:max_stack_size":64},
            "minecraft:iron_ingot":{"minecraft:max_stack_size":64},
            "minecraft:book":{"minecraft:max_stack_size":64},
            "minecraft:enchanted_book":{"minecraft:max_stack_size":1},
            "minecraft:goat_horn":{"minecraft:max_stack_size":1},
            "minecraft:sentry_armor_trim_smithing_template":{"minecraft:max_stack_size":64}
        }"#,
    )
    .unwrap();
    write_regular_goat_horn_data(&root);
    fs::write(
        root.join("data/minecraft/enchantment/unbreaking.json"),
        r##"{"anvil_cost":2,"description":{"translate":"enchantment.minecraft.unbreaking"},"max_cost":{"base":55,"per_level_above_first":8},"max_level":3,"min_cost":{"base":5,"per_level_above_first":8},"slots":["any"],"supported_items":"#minecraft:enchantable/durability","weight":5}"##,
    )
    .unwrap();
    fs::write(
        root.join("data/minecraft/tags/enchantment/on_random_loot.json"),
        r#"{"values":["minecraft:unbreaking"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("data/minecraft/loot_table/chests/pillager_outpost.json"),
        r##"{
            "type":"minecraft:chest",
            "pools":[
                {"rolls":{"type":"minecraft:uniform","min":0,"max":1},"entries":[{"type":"minecraft:item","name":"minecraft:crossbow"}]},
                {"rolls":{"type":"minecraft:uniform","min":2,"max":3},"entries":[
                    {"type":"minecraft:item","name":"minecraft:wheat","weight":7,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":3,"max":5}}},
                    {"type":"minecraft:item","name":"minecraft:potato","weight":5,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":2,"max":5}}},
                    {"type":"minecraft:item","name":"minecraft:carrot","weight":5,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":3,"max":5}}}
                ]},
                {"rolls":{"type":"minecraft:uniform","min":1,"max":3},"entries":[
                    {"type":"minecraft:item","name":"minecraft:dark_oak_log","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":2,"max":3}}}
                ]},
                {"rolls":{"type":"minecraft:uniform","min":2,"max":3},"entries":[
                    {"type":"minecraft:item","name":"minecraft:experience_bottle","weight":7},
                    {"type":"minecraft:item","name":"minecraft:string","weight":4,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":6}}},
                    {"type":"minecraft:item","name":"minecraft:arrow","weight":4,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":2,"max":7}}},
                    {"type":"minecraft:item","name":"minecraft:tripwire_hook","weight":3,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":3}}},
                    {"type":"minecraft:item","name":"minecraft:iron_ingot","weight":3,"modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":3}}},
                    {"type":"minecraft:item","name":"minecraft:book","modifier":{"type":"minecraft:enchant_randomly","options":"#minecraft:on_random_loot"}}
                ]},
                {"rolls":{"type":"minecraft:uniform","min":0,"max":1},"entries":[{"type":"minecraft:item","name":"minecraft:goat_horn"}],"modifier":{"type":"minecraft:set_instrument","options":"#minecraft:regular_goat_horns"}},
                {"rolls":1,"entries":[
                    {"type":"minecraft:empty","weight":3},
                    {"type":"minecraft:item","name":"minecraft:sentry_armor_trim_smithing_template","modifier":{"type":"minecraft:set_count","count":2}}
                ]}
            ],
            "random_sequence":"minecraft:chests/pillager_outpost"
        }"##,
    )
    .unwrap();

    let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    let facts = blank_facts();

    let mut horn_count = 0usize;
    let mut seen_horns = std::collections::BTreeSet::new();
    let mut trim_after_horn = 0usize;
    for seed in 0..120 {
        let mut random = LegacyRandom::new(seed);
        let stacks = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            "minecraft:chests/pillager_outpost",
            &mut random,
        )
        .unwrap();

        // Mirror Java 26.3's exact RNG draws across all 6 pools of `chests/pillager_outpost`.
        let mut r = LegacyRandom::new(seed);
        let uniform = |r: &mut LegacyRandom, min: i32, max: i32| -> i32 {
            min + r.next_int_bound(max - min + 1).unwrap()
        };
        let mut expected: Vec<(String, i32, Option<String>)> = Vec::new();
        // Pool 0: crossbow
        for _ in 0..uniform(&mut r, 0, 1) {
            expected.push(("minecraft:crossbow".into(), 1, None));
        }
        // Pool 1: wheat(7), potato(5), carrot(5)
        for _ in 0..uniform(&mut r, 2, 3) {
            let pick = r.next_int_bound(17).unwrap();
            if pick < 7 {
                expected.push(("minecraft:wheat".into(), uniform(&mut r, 3, 5), None));
            } else if pick < 12 {
                expected.push(("minecraft:potato".into(), uniform(&mut r, 2, 5), None));
            } else {
                expected.push(("minecraft:carrot".into(), uniform(&mut r, 3, 5), None));
            }
        }
        // Pool 2: dark_oak_log
        for _ in 0..uniform(&mut r, 1, 3) {
            expected.push(("minecraft:dark_oak_log".into(), uniform(&mut r, 2, 3), None));
        }
        // Pool 3: exp_bottle(7), string(4), arrow(4), tripwire_hook(3), iron_ingot(3), book(1)
        for _ in 0..uniform(&mut r, 2, 3) {
            let pick = r.next_int_bound(22).unwrap();
            if pick < 7 {
                expected.push(("minecraft:experience_bottle".into(), 1, None));
            } else if pick < 11 {
                expected.push(("minecraft:string".into(), uniform(&mut r, 1, 6), None));
            } else if pick < 15 {
                expected.push(("minecraft:arrow".into(), uniform(&mut r, 2, 7), None));
            } else if pick < 18 {
                expected.push((
                    "minecraft:tripwire_hook".into(),
                    uniform(&mut r, 1, 3),
                    None,
                ));
            } else if pick < 21 {
                expected.push(("minecraft:iron_ingot".into(), uniform(&mut r, 1, 3), None));
            } else {
                let _ = r.next_int_bound(1).unwrap();
                let _ = uniform(&mut r, 1, 3);
                expected.push(("minecraft:enchanted_book".into(), 1, None));
            }
        }
        // Pool 4: goat_horn with set_instrument #minecraft:regular_goat_horns
        let rolled_horn = uniform(&mut r, 0, 1) == 1;
        if rolled_horn {
            let inst = REGULAR_GOAT_HORNS[r.next_int_bound(4).unwrap() as usize];
            expected.push(("minecraft:goat_horn".into(), 1, Some(inst.into())));
            horn_count += 1;
            seen_horns.insert(inst);
        }
        // Pool 5: empty(3), sentry_armor_trim_smithing_template(1, count 2)
        if r.next_int_bound(4).unwrap() == 3 {
            expected.push((
                "minecraft:sentry_armor_trim_smithing_template".into(),
                2,
                None,
            ));
            if rolled_horn {
                trim_after_horn += 1;
            }
        }

        let got: Vec<(String, i32, Option<String>)> = stacks
            .iter()
            .map(|s| {
                let explicit_inst = s
                    .data()
                    .and_then(|d| d.other("minecraft:instrument"))
                    .and_then(|tag| match tag {
                        sunrise_core::nbt::Tag::String(v) => Some(v.to_string_lossy()),
                        _ => None,
                    });
                (s.item.to_string(), s.count as i32, explicit_inst)
            })
            .collect();
        assert_eq!(got, expected, "seed {seed}");
        assert_eq!(
            <(u64, Option<f64>)>::from(&random),
            <(u64, Option<f64>)>::from(&r),
            "seed {seed} RNG state drifted"
        );
    }
    assert!(horn_count > 40, "expected horns across 120 seeds");
    assert_eq!(seen_horns.len(), REGULAR_GOAT_HORNS.len());
    assert!(
        trim_after_horn > 0,
        "expected seeds with both horn and Pool 5 trim"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_catalog_refuses_an_unknown_instrument_or_instrument_tag() {
    for (options, known) in [
        ("minecraft:ponder_goat_horn", true),
        ("minecraft:missing_horn", false),
        ("#minecraft:missing_horns", false),
    ] {
        let seq = NEXT_LUCK_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "sunrise-loot-instrument-unknown-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/loot_table/test")).unwrap();
        fs::write(root.join("items.json"), r#"{"minecraft:goat_horn":{}}"#).unwrap();
        write_regular_goat_horn_data(&root);
        fs::write(
            root.join("data/minecraft/loot_table/test/horn.json"),
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:goat_horn"}}],"modifier":{{"type":"minecraft:set_instrument","options":"{options}"}}}}]}}"#
            ),
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
        match Items::catalog(&root, &PackOverlay::NONE, &defaults) {
            Ok(_) => assert!(known, "{options} loaded"),
            Err(error) => {
                let error = error.to_string();
                assert!(
                    !known && error.contains("missing_horn"),
                    "{options}: {error}"
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn set_random_potion_tag_picks_in_vanilla_order_and_advances_rng() {
    let seq = NEXT_LUCK_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "sunrise-loot-potion-tag-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/test")).unwrap();
    fs::create_dir_all(root.join("data/minecraft/tags/potion")).unwrap();
    fs::write(root.join("items.json"), r#"{"minecraft:potion":{}}"#).unwrap();
    fs::write(
        root.join("data/minecraft/tags/potion/test_potions.json"),
        r#"{"values":["minecraft:water","minecraft:night_vision","minecraft:swiftness"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("data/minecraft/loot_table/test/potion.json"),
        r##"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion"}],"modifier":{"type":"minecraft:set_random_potion","options":"#minecraft:test_potions"}}]}"##,
    )
    .unwrap();

    let defaults = sunrise_world::item_defaults::shared(&root).unwrap();
    let mut items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    items.set_tags(
        crate::items::TagRegistry::Potion,
        std::collections::HashMap::from([(
            "minecraft:test_potions".into(),
            vec![
                "minecraft:water".into(),
                "minecraft:night_vision".into(),
                "minecraft:swiftness".into(),
            ],
        )]),
    );
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    let facts = blank_facts();
    let order = [
        "minecraft:water",
        "minecraft:night_vision",
        "minecraft:swiftness",
    ];

    for seed in 0..24 {
        let mut random = LegacyRandom::new(seed);
        let stacks = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            "minecraft:test/potion",
            &mut random,
        )
        .unwrap();
        let mut reference = LegacyRandom::new(seed);
        let expected = order[reference.next_int_bound(3).unwrap() as usize];
        assert_eq!(stacks[0].potion(), Some(expected), "seed {seed}");
        assert_eq!(
            <(u64, Option<f64>)>::from(&random),
            <(u64, Option<f64>)>::from(&reference),
            "seed {seed}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
