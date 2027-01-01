//! The survival Parts in a decorating region, through the hooks the executable installs.
use super::*;
use crate::{
    block_collision::BlockCollisionRegistry,
    block_placement::BlockPlacementBindings,
    block_properties::BlockPropertiesRegistry,
    block_support::BlockSupportRegistry,
    block_survival::{
        BlockSurvivalRegistry, SurvivalDefinitions, SurvivalRule,
        part_tests::{Blocks, blocks},
    },
    collision::CachedCollisionRegistry,
    level::{LevelAccess, SoilQuery, Ticks},
    native_survival_hooks::{NativeSurvivalHooks, SurvivalHookMask, SurvivalRead, with_test_hooks},
    registry::BlockRegistry,
    worldgen::{
        biome_chunk::BiomeChunk,
        block_predicate::BlockPredicate,
        generator::GenBlockState,
        simple_block::SimpleBlockFeature,
        state_provider::{StateProviderBindings, StateProviderCatalog},
        tags::TagDefinitions,
        terrain::TerrainChunk,
    },
};
use std::{
    cell::{Cell, RefCell},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use sunrise_core::{
    level_key::LevelKey,
    nbt::{Compound, Tag},
    random::LegacyRandom,
};

type SoilRecord = (BlockStateId, BlockStateId, [i32; 3], Direction);

thread_local! {
    static SOIL_SEEN: RefCell<Vec<([i32; 3], Direction)>> = const { RefCell::new(Vec::new()) };
    static CAN_SURVIVE_CALLS: Cell<usize> = const { Cell::new(0) };
    static SOIL_ANSWER: Cell<SurvivalAnswer> = const { Cell::new(SurvivalAnswer::Unanswered) };
    static SOIL_RECORDS: RefCell<Vec<SoilRecord>> = const { RefCell::new(Vec::new()) };
}

fn name(level: &dyn SurvivalRead, state: BlockStateId) -> &'static str {
    level.registry().state(state).unwrap().name.as_str()
}
/// `test:lily` has no rule: its Part wants sand, which it reads from the region.
fn can_survive(level: &dyn SurvivalRead, state: BlockStateId, pos: [i32; 3]) -> SurvivalAnswer {
    assert_eq!(level.level_key(), Some(LevelKey::END));
    assert!(level.is_loaded(pos));
    if name(level, state) != "test:lily" {
        return SurvivalAnswer::Unanswered;
    }
    let below = level.block_state([pos[0], pos[1] - 1, pos[2]]).unwrap();
    SurvivalAnswer::Answer(name(level, below) == "minecraft:sand")
}
/// `test:loam` sustains every plant.
fn can_sustain_plant(
    level: &dyn SurvivalRead,
    _: BlockStateId,
    ground: BlockStateId,
    ground_pos: [i32; 3],
    facing: Direction,
) -> SurvivalAnswer {
    assert_eq!(level.block_state(ground_pos), Some(ground));
    SOIL_SEEN.with_borrow_mut(|seen| seen.push((ground_pos, facing)));
    if name(level, ground) == "test:loam" {
        SurvivalAnswer::Answer(true)
    } else {
        SurvivalAnswer::Unanswered
    }
}
/// Dandelions also stand on sand.
fn may_place_on(
    level: &dyn SurvivalRead,
    state: BlockStateId,
    ground: BlockStateId,
    _: [i32; 3],
) -> SurvivalAnswer {
    if [name(level, state), name(level, ground)] == ["minecraft:dandelion", "minecraft:sand"] {
        SurvivalAnswer::Answer(true)
    } else {
        SurvivalAnswer::Unanswered
    }
}
const HOOKS: NativeSurvivalHooks = NativeSurvivalHooks {
    listened: || SurvivalHookMask::ALL,
    can_survive,
    can_sustain_plant,
    may_place_on,
};
/// Hooks of a game whose mods have no survival Part: asking one is a failure.
const SILENT: NativeSurvivalHooks = NativeSurvivalHooks {
    listened: || SurvivalHookMask::NONE,
    can_survive: |_, _, _| panic!("no Part listens"),
    can_sustain_plant: |_, _, _, _, _| panic!("no Part listens"),
    may_place_on: |_, _, _, _| panic!("no Part listens"),
};

/// The plants placed, each over its own ground.
const PLANTS: [(&str, &str); 7] = [
    ("minecraft:dandelion", "minecraft:dirt"),
    ("minecraft:dandelion", "minecraft:sand"),
    ("minecraft:dandelion", "minecraft:stone"),
    ("minecraft:dandelion", "test:loam"),
    ("test:lily", "minecraft:sand"),
    ("test:lily", "minecraft:stone"),
    ("minecraft:soul_fire", "minecraft:soul_sand"),
];

/// Runs `test` over an empty End region of `registry`, survival read from `blocks` or else `behaviours`.
fn with_region<T>(
    registry: &'static crate::registry::BlockRegistry,
    blocks: Option<&BlockBehavior>,
    behaviours: Option<&crate::level::Behaviours>,
    test: impl FnOnce(&mut World<'_>) -> T,
) -> T {
    let gen_states = GenBlockStates::new(
        (0..registry.len())
            .map(|id| {
                let name = &registry.state(BlockStateId(id as u32)).unwrap().name;
                let air = name.ends_with("air");
                GenBlockState {
                    air,
                    air_block: name.as_str() == "minecraft:air",
                    motion: !air,
                    no_leaves: !air,
                    fluid: false,
                }
            })
            .collect(),
    );
    let decoration = Decoration {
        plan: FeatureDecorationPlan::new(vec![]).unwrap(),
        names: Vec::new(),
        features: Vec::new(),
        biome_features: Vec::new(),
        bindings: FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap(),
        weather: None,
        blocks: FeatureBlocks::from_registry(registry).unwrap(),
        catalog: FeatureCatalog::from_resources(
            &BTreeMap::new(),
            &BTreeMap::new(),
            &TagDefinitions::default(),
        )
        .unwrap(),
        named: Default::default(),
        postprocess_self: Vec::new(),
        postprocess_above: Vec::new(),
        top_layers: Vec::new(),
    };
    let mut chunks = Vec::new();
    let mut biomes = Vec::new();
    for z in -1..=1 {
        for x in -1..=1 {
            let pos = ChunkPos::new(x, z);
            let mut chunk = TerrainChunk::new(pos, -64, 128, registry, gen_states.clone()).unwrap();
            chunk.set_generation_stage(PreLightChunkStage::Terrain);
            chunks.push(chunk);
            biomes.push(BiomeChunk::new(pos, -64, 128, BiomeId(0)).unwrap());
        }
    }
    let center = ChunkPos::new(0, 0);
    let biome_quarts = biomes[4].quart_range();
    let mut random = LegacyRandom::new(0);
    test(&mut World {
        worldgen_session: 0,
        pinned_hooks: None,
        full: Vec::new(),
        dependencies: None,
        block_entities: Vec::new(),
        entities: Vec::new(),
        level_random: &mut random,
        structure_mobs: None,
        starts: Vec::new(),
        biome_names: &[],
        biome_keys: Arc::new(mod_api::__private::BiomeKeys::new(0, [])),
        monster_room_mobs: None,
        blocks,
        region: TerrainRegion::new(chunks, WorldGenerationContext::new(-64, 128, 0))
            .unwrap()
            .with_level_key(Some(LevelKey::END)),
        biomes: BiomeRegion::new(biomes, obfuscate_seed(0)).unwrap(),
        zone: GenerationWriteZone::new(center, FEATURES_WRITE_RADIUS),
        center,
        uniform_biomes: Vec::new(),
        biome_quarts,
        decoration: &decoration,
        temperatures: &mut [],
        behaviours,
        build: (-64, 64),
        shape_ticks: std::cell::RefCell::new(crate::level::Ticks::new(0)),
        last_tag: None,
        floor_bounds: [None; 9],
        shape_capture: Default::default(),
        ore_scratch: None,
    })
}

/// Places each of `PLANTS` with a `minecraft:simple_block` feature; None where survival could not be answered.
fn placed() -> Vec<Option<bool>> {
    let blocks = blocks();
    let states = PLANTS.map(|(plant, ground)| (blocks.state(plant), blocks.state(ground)));
    let Blocks {
        registry,
        properties,
        support,
        collision,
        survival,
    } = blocks;
    let behavior = BlockBehavior {
        properties,
        support,
        collision,
        survival,
        double_plants: BTreeSet::new(),
        mossy_carpets: BTreeSet::new(),
    };
    let placement = BlockPlacementBindings::new(
        registry,
        &behavior.properties,
        &behavior.double_plants,
        &behavior.mossy_carpets,
    )
    .unwrap();
    let providers =
        StateProviderBindings::new(registry, BTreeSet::new(), &BTreeMap::new()).unwrap();
    let providers_by_name = StateProviderCatalog::from_resources(&BTreeMap::new()).unwrap();
    with_region(registry, Some(&behavior), None, |world| {
        place_each(world, states, &placement, &providers, &providers_by_name)
    })
}

fn place_each(
    world: &mut World<'_>,
    states: [(BlockStateId, BlockStateId); PLANTS.len()],
    placement: &BlockPlacementBindings<'_>,
    providers: &StateProviderBindings<'_>,
    providers_by_name: &StateProviderCatalog,
) -> Vec<Option<bool>> {
    let mut answers = Vec::new();
    for (x, ((plant, _), (state, ground))) in (0..).zip(PLANTS.into_iter().zip(states)) {
        let pos = [x, 1, 0];
        assert!(world.set_block([x, 0, 0], ground, 2).unwrap());
        // A `would_survive` predicate asks the same question as the feature.
        let predicate = BlockPredicate::WouldSurvive {
            state,
            offset: [0; 3],
        };
        let would_survive = predicate.test(world, pos).ok();
        let feature = SimpleBlockFeature::from_json(
            &format!(r#"{{"to_place":{{"type":"minecraft:simple","state":{{"id":"{plant}"}}}}}}"#),
            providers,
            providers_by_name,
            placement,
        )
        .unwrap();
        let placed = feature.place(world, &mut LegacyRandom::new(1), pos).ok();
        assert_eq!(placed, would_survive, "{plant}");
        assert_eq!(
            world.block(pos).unwrap() == state,
            placed == Some(true),
            "{plant}"
        );
        answers.push(placed);
    }
    answers
}

#[test]
fn a_decorating_region_places_what_the_survival_parts_allow() {
    let expected = [true, true, false, true, true, false, true].map(Some);
    let run = || {
        SOIL_SEEN.with_borrow_mut(Vec::clear);
        let placed = with_test_hooks(HOOKS, placed);
        let expected_soil: Vec<_> = (0..4)
            .flat_map(|x| [([x, 0, 0], Direction::Up); 2])
            .collect();
        assert_eq!(SOIL_SEEN.with_borrow(Vec::clone), expected_soil);
        placed
    };
    assert_eq!(run(), expected);
    // A worldgen worker answers as the server thread does.
    let worker = std::thread::spawn(run);
    assert_eq!(worker.join().unwrap(), expected);
}

#[test]
fn a_decorating_region_without_survival_parts_keeps_its_rules() {
    let expected = [
        Some(true),
        Some(false),
        Some(false),
        Some(false),
        None,
        None,
        Some(true),
    ];
    assert_eq!(with_test_hooks(SILENT, placed), expected);
    assert_eq!(placed(), expected);
}

#[test]
#[ignore = "daily"]
fn shape_reads_answer_only_loaded_positions_with_either_backend() {
    let Blocks {
        registry,
        properties,
        support,
        collision,
        survival,
    } = blocks();
    let behavior = BlockBehavior {
        properties,
        support,
        collision,
        survival,
        double_plants: BTreeSet::new(),
        mossy_carpets: BTreeSet::new(),
    };
    let unloaded = [[0, 64, 0], [0, -65, 0], [512, 0, 0]];
    let reads_nothing = |world: &World<'_>| {
        for pos in unloaded {
            let sturdy = SurvivalRead::face_sturdy(world, pos, Direction::Up, SupportType::Full);
            assert_eq!(sturdy, None, "{pos:?}");
            let shape = SurvivalRead::collision_shape(world, pos);
            assert!(shape.is_none(), "{pos:?}");
        }
    };
    with_region(registry, Some(&behavior), None, |world| {
        reads_nothing(world)
    });

    let root =
        crate::prepared_test_root::prepared_root(&[&["facts.json", "block-behaviours.json"]]);
    let registry: &'static _ =
        Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let behaviours = crate::level::Behaviours::load(registry, &root).unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    with_region(registry, None, Some(&behaviours), |world| {
        assert!(world.set_block([0, 0, 0], stone, 2).unwrap());
        for support in [SupportType::Full, SupportType::Center, SupportType::Rigid] {
            let sturdy = SurvivalRead::face_sturdy(world, [0; 3], Direction::Up, support);
            assert_eq!(sturdy, Some(true));
        }
        let shape = SurvivalRead::collision_shape(world, [0; 3]);
        assert!(shape.is_some_and(|shape| !shape.is_empty()));
        reads_nothing(world);
    });
}

#[test]
fn a_running_feature_reads_its_listeners_once() {
    static READ: AtomicUsize = AtomicUsize::new(0);
    const COUNTING: NativeSurvivalHooks = NativeSurvivalHooks {
        listened: || {
            READ.fetch_add(1, Ordering::Relaxed);
            SurvivalHookMask::NONE
        },
        ..SILENT
    };
    let Blocks {
        registry,
        properties,
        support,
        collision,
        survival,
    } = blocks();
    let behavior = BlockBehavior {
        properties,
        support,
        collision,
        survival,
        double_plants: BTreeSet::new(),
        mossy_carpets: BTreeSet::new(),
    };
    with_test_hooks(COUNTING, || {
        with_region(registry, Some(&behavior), None, |world| {
            world.pinned(|world| {
                for _ in 0..3 {
                    assert!(!SurvivalWorld::asks_parts(world));
                }
            });
        });
    });
    assert_eq!(READ.load(Ordering::Relaxed), 1);
}

/// Hooks with only `CAN_SURVIVE` subscribed: soil and plant hooks must not be called.
const CAN_SURVIVE_ONLY: NativeSurvivalHooks = NativeSurvivalHooks {
    listened: || SurvivalHookMask::CAN_SURVIVE,
    can_survive: |_, _, _| {
        CAN_SURVIVE_CALLS.with(|c| c.set(c.get() + 1));
        SurvivalAnswer::Unanswered
    },
    can_sustain_plant: |_, _, _, _, _| panic!("can_sustain_plant must not run without its bit"),
    may_place_on: |_, _, _, _| panic!("may_place_on must not run without its bit"),
};

/// Hooks with only `CAN_SUSTAIN_PLANT` subscribed, recording every query and returning `SOIL_ANSWER`.
const SOIL_ONLY: NativeSurvivalHooks = NativeSurvivalHooks {
    listened: || SurvivalHookMask::CAN_SUSTAIN_PLANT,
    can_survive: |_, _, _| panic!("can_survive must not run without its bit"),
    can_sustain_plant: |level, state, ground, ground_pos, facing| {
        assert_eq!(level.block_state(ground_pos), Some(ground));
        SOIL_RECORDS.with_borrow_mut(|records| records.push((state, ground, ground_pos, facing)));
        SOIL_ANSWER.with(Cell::get)
    },
    may_place_on: |_, _, _, _| panic!("may_place_on must not run without its bit"),
};

fn state_prop(registry: &BlockRegistry, name: &str, key: &str, value: &str) -> BlockStateId {
    (0..registry.len())
        .map(|i| BlockStateId(i as u32))
        .find(|&id| {
            let s = registry.state(id).unwrap();
            s.name == name && s.properties.get(key).map(String::as_str) == Some(value)
        })
        .unwrap_or_else(|| panic!("missing state {name}[{key}={value}]"))
}

/// Minimal table-backend block behavior with vegetation, cocoa, and hanging mangrove propagule.
fn directional_soil_blocks() -> (&'static BlockRegistry, BlockBehavior) {
    const SIMPLE: [&str; 11] = [
        "minecraft:air",
        "minecraft:cave_air",
        "minecraft:void_air",
        "minecraft:stone",
        "minecraft:cobblestone",
        "minecraft:end_stone",
        "minecraft:obsidian",
        "minecraft:dirt",
        "minecraft:jungle_log",
        "minecraft:mangrove_leaves",
        "minecraft:dandelion",
    ];
    let mut states: Vec<Tag> = SIMPLE.map(|n| Tag::String(n.into())).into();
    let mut defaults: Compound = SIMPLE
        .iter()
        .enumerate()
        .map(|(i, &n)| (n.into(), Tag::Int(i as i32)))
        .collect();
    defaults.insert("minecraft:cocoa".into(), Tag::Int(states.len() as i32));
    states.push(Tag::compound([
        ("id", Tag::String("minecraft:cocoa".into())),
        (
            "properties",
            Tag::compound([("facing", Tag::String("east".into()))]),
        ),
    ]));
    defaults.insert(
        "minecraft:mangrove_propagule".into(),
        Tag::Int(states.len() as i32),
    );
    for hanging in ["false", "true"] {
        states.push(Tag::compound([
            ("id", Tag::String("minecraft:mangrove_propagule".into())),
            (
                "properties",
                Tag::compound([("hanging", Tag::String(hanging.into()))]),
            ),
        ]));
    }
    static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(|| {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.clone())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap()
    });
    let empty = Tag::compound([
        ("x", Tag::LongArray(vec![0])),
        ("y", Tag::LongArray(vec![0])),
        ("z", Tag::LongArray(vec![0])),
        ("occupied", Tag::ByteArray(vec![])),
        ("cube", Tag::Byte(0)),
        ("cube_axes", Tag::Byte(0)),
        ("discrete_min", Tag::IntArray(vec![0; 3])),
        ("discrete_max", Tag::IntArray(vec![0; 3])),
    ]);
    let shapes = |kind: Option<&str>| {
        let mut table = Compound::from([
            ("DataVersion".into(), Tag::Int(crate::DATA_VERSION)),
            ("states".into(), Tag::List(states.clone())),
            ("shapes".into(), Tag::List(vec![empty.clone()])),
            ("cached_shapes".into(), Tag::IntArray(vec![0; states.len()])),
        ]);
        if let Some(kind) = kind {
            table.insert("Kind".into(), Tag::String(kind.into()));
        }
        Tag::Compound(table)
    };
    let collisions = CachedCollisionRegistry::from_nbt(&shapes(None), registry).unwrap();
    let support =
        Arc::new(BlockSupportRegistry::from_nbt(&shapes(Some("block_support")), registry).unwrap());
    let byte_per_block = SIMPLE
        .into_iter()
        .chain(["minecraft:cocoa", "minecraft:mangrove_propagule"])
        .map(|n| (n.into(), Tag::Byte(0)))
        .collect();
    let properties = BlockPropertiesRegistry::from_nbt(
        &Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.clone())),
            ("blocks", Tag::Compound(byte_per_block)),
            ("occlusion", shapes(None)),
        ]),
        &collisions,
    )
    .unwrap();
    let collision = Arc::new(BlockCollisionRegistry::new(Arc::new(collisions)).unwrap());
    let tag = |k: &str, v: &str| (format!("minecraft:{k}"), vec![format!("minecraft:{v}")]);
    let survival = BlockSurvivalRegistry::new(
        registry,
        &properties,
        support.clone(),
        collision.clone(),
        &SurvivalDefinitions {
            rules: BTreeMap::from([
                (
                    "minecraft:dandelion".into(),
                    SurvivalRule::TagBelow("minecraft:supports_vegetation".into()),
                ),
                ("minecraft:cocoa".into(), SurvivalRule::Cocoa),
                (
                    "minecraft:mangrove_propagule".into(),
                    SurvivalRule::MangrovePropagule,
                ),
            ]),
            vegetation: BTreeSet::from(["minecraft:dandelion".into()]),
            ..Default::default()
        },
        &BTreeMap::from([
            tag("supports_vegetation", "dirt"),
            tag("supports_cocoa", "jungle_log"),
            tag("supports_mangrove_propagule", "dirt"),
            tag("supports_hanging_mangrove_propagule", "mangrove_leaves"),
        ]),
        &BTreeMap::new(),
    )
    .unwrap();
    let behavior = BlockBehavior {
        properties,
        support,
        collision,
        survival,
        double_plants: BTreeSet::new(),
        mossy_carpets: BTreeSet::new(),
    };
    (registry, behavior)
}

/// Verifies hook bit-gating, non-`Up` facing forwarding, and `Inert` retention on either backend.
fn assert_directional_soil_and_inert(world: &mut World<'_>, registry: &'static BlockRegistry) {
    let air = registry.default_state("minecraft:air").unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    let jungle_log = registry.default_state("minecraft:jungle_log").unwrap();
    let mangrove_leaves = registry.default_state("minecraft:mangrove_leaves").unwrap();
    let dandelion = registry.default_state("minecraft:dandelion").unwrap();
    let cocoa_east = state_prop(registry, "minecraft:cocoa", "facing", "east");
    let hanging_propagule = state_prop(registry, "minecraft:mangrove_propagule", "hanging", "true");
    let plant_pos = [0, 1, 0];
    let below_pos = [0, 0, 0];
    let east_pos = [1, 1, 0];
    let above_pos = [0, 2, 0];

    assert!(world.set_block(below_pos, dirt, 2).unwrap());
    assert!(world.set_block(plant_pos, air, 2).unwrap());
    assert!(world.set_block(east_pos, jungle_log, 2).unwrap());
    assert!(world.set_block(above_pos, mangrove_leaves, 2).unwrap());

    // `CAN_SURVIVE` without `CAN_SUSTAIN_PLANT` must never invoke `can_sustain_plant` or trip `ask_soil`.
    CAN_SURVIVE_CALLS.with(|c| c.set(0));
    with_test_hooks(CAN_SURVIVE_ONLY, || {
        world.pinned(|world| {
            assert!(SurvivalWorld::asks_parts(world));
            assert!(!SurvivalWorld::asks_can_sustain_plant(world));
            assert!(world.block_survives(dandelion, plant_pos).unwrap());
            assert!(world.block_survives(cocoa_east, plant_pos).unwrap());
            assert!(world.block_survives(hanging_propagule, plant_pos).unwrap());
        });
    });
    assert_eq!(CAN_SURVIVE_CALLS.with(Cell::get), 3);

    let cases = [
        (cocoa_east, east_pos, Direction::West, jungle_log),
        (
            hanging_propagule,
            above_pos,
            Direction::Down,
            mangrove_leaves,
        ),
    ];
    with_test_hooks(SOIL_ONLY, || {
        world.pinned(|world| {
            assert!(SurvivalWorld::asks_can_sustain_plant(world));
            for (plant, ground_pos, expected_facing, vanilla_ground) in cases {
                // Soil allows a non-vanilla block on the expected face.
                assert!(world.set_block(plant_pos, air, 2).unwrap());
                assert!(world.set_block(ground_pos, stone, 2).unwrap());
                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                SOIL_ANSWER.with(|a| a.set(SurvivalAnswer::Answer(true)));
                assert!(world.block_survives(plant, plant_pos).unwrap());
                assert_eq!(
                    SOIL_RECORDS.with_borrow(Vec::clone),
                    vec![(plant, stone, ground_pos, expected_facing)]
                );

                // Soil refuses a vanilla-valid block on the expected face.
                assert!(world.set_block(ground_pos, vanilla_ground, 2).unwrap());
                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                SOIL_ANSWER.with(|a| a.set(SurvivalAnswer::Answer(false)));
                assert!(!world.block_survives(plant, plant_pos).unwrap());
                assert_eq!(
                    SOIL_RECORDS.with_borrow(Vec::clone),
                    vec![(plant, vanilla_ground, ground_pos, expected_facing)]
                );

                // `Inert` refuses absent plants on vanilla ground, but retains a plant present at `plant_pos`.
                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                SOIL_ANSWER.with(|a| a.set(SurvivalAnswer::Inert));
                assert!(!world.block_survives(plant, plant_pos).unwrap());
                assert_eq!(
                    SOIL_RECORDS.with_borrow(Vec::clone),
                    vec![(plant, vanilla_ground, ground_pos, expected_facing)]
                );

                assert!(world.set_block(plant_pos, plant, 2).unwrap());
                assert!(world.set_block(ground_pos, stone, 2).unwrap());
                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                assert!(world.block_survives(plant, plant_pos).unwrap());
                assert_eq!(
                    SOIL_RECORDS.with_borrow(Vec::clone),
                    vec![(plant, stone, ground_pos, expected_facing)]
                );
            }
        });
    });
}

#[test]
fn shape_level_gates_and_forwards_soil_queries() {
    let (registry, behavior) = directional_soil_blocks();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let cocoa_east = state_prop(registry, "minecraft:cocoa", "facing", "east");
    let query = SoilQuery {
        plant: cocoa_east,
        plant_pos: BlockPos::new(0, 1, 0),
        ground: stone,
        ground_pos: BlockPos::new(1, 1, 0),
        facing: Direction::West,
    };
    with_region(registry, Some(&behavior), None, |world| {
        assert!(world.set_block([1, 1, 0], stone, 2).unwrap());
        let ticks = Ticks::new(0);

        with_test_hooks(CAN_SURVIVE_ONLY, || {
            world.pinned(|world| {
                let level = ShapeLevel {
                    world,
                    random: LevelRandom::for_level(LegacyRandom::new(0)),
                };
                assert!(!level.asks_can_sustain_plant());
                let mut sustains = None;
                assert!(!level.before_can_sustain_plant(&ticks, None, query, &mut sustains));
                assert_eq!(sustains, None);
            });
        });

        with_test_hooks(SOIL_ONLY, || {
            world.pinned(|world| {
                let level = ShapeLevel {
                    world,
                    random: LevelRandom::for_level(LegacyRandom::new(0)),
                };
                assert!(level.asks_can_sustain_plant());

                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                SOIL_ANSWER.with(|a| a.set(SurvivalAnswer::Answer(true)));
                let mut sustains = None;
                assert!(!level.before_can_sustain_plant(&ticks, None, query, &mut sustains));
                assert_eq!(sustains, Some(true));
                assert_eq!(
                    SOIL_RECORDS.with_borrow(Vec::clone),
                    vec![(cocoa_east, stone, [1, 1, 0], Direction::West)]
                );

                SOIL_RECORDS.with_borrow_mut(Vec::clear);
                SOIL_ANSWER.with(|a| a.set(SurvivalAnswer::Inert));
                let mut sustains = None;
                assert!(level.before_can_sustain_plant(&ticks, None, query, &mut sustains));
                assert_eq!(sustains, None);
            });
        });
    });
}

#[test]
fn table_backend_gates_soil_hooks_and_forwards_non_up_facing() {
    let (registry, behavior) = directional_soil_blocks();
    with_region(registry, Some(&behavior), None, |world| {
        assert_directional_soil_and_inert(world, registry);
    });
}

#[test]
#[ignore = "daily"]
fn behaviours_backend_gates_soil_hooks_and_forwards_non_up_facing() {
    let root =
        crate::prepared_test_root::prepared_root(&[&["facts.json", "block-behaviours.json"]]);
    let registry: &'static _ =
        Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let behaviours = crate::level::Behaviours::load(registry, &root).unwrap();
    with_region(registry, None, Some(&behaviours), |world| {
        assert_directional_soil_and_inert(world, registry);
    });
}
