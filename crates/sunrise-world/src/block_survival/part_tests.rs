//! The survival Parts' place among the rules, over a small synthetic registry.
use super::*;
use crate::{
    block_collision::ShulkerCollisionState, collision::CachedCollisionRegistry,
    dynamic_support::DynamicSupportWorld, native_survival_hooks::SurvivalAnswer::*,
};
use std::sync::OnceLock;
use sunrise_core::{
    geometry::VoxelShape,
    nbt::{Compound, Tag},
};

/// The tests' plants and grounds: `test:lily` has no rule, `test:reed` only declares vegetation rules.
const BLOCKS: [&str; 15] = [
    "minecraft:air",
    "minecraft:cave_air",
    "minecraft:void_air",
    "minecraft:stone",
    "minecraft:cobblestone",
    "minecraft:end_stone",
    "minecraft:obsidian",
    "minecraft:sand",
    "minecraft:dirt",
    "minecraft:soul_sand",
    "minecraft:dandelion",
    "minecraft:soul_fire",
    "test:loam",
    "test:lily",
    "test:reed",
];

/// What a generated region needs to place these blocks, every shape empty.
pub(crate) struct Blocks {
    pub(crate) registry: &'static BlockRegistry,
    pub(crate) properties: BlockPropertiesRegistry<'static>,
    pub(crate) support: Arc<BlockSupportRegistry<'static>>,
    pub(crate) collision: Arc<BlockCollisionRegistry<'static>>,
    pub(crate) survival: BlockSurvivalRegistry<'static>,
}
impl Blocks {
    pub(crate) fn state(&self, name: &str) -> BlockStateId {
        self.registry.default_state(name).unwrap()
    }
}

fn registry(states: &[Tag]) -> &'static BlockRegistry {
    static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let defaults: Compound = (BLOCKS.iter().copied())
            .chain(["minecraft:pale_moss_carpet"])
            .enumerate()
            .map(|(i, name)| (name.into(), Tag::Int(i as i32)))
            .collect();
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.to_vec())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap()
    })
}

pub(crate) fn blocks() -> Blocks {
    let mut states: Vec<Tag> = BLOCKS.map(|name| Tag::String(name.into())).into();
    // `BlockPlacementBindings` binds every pale moss carpet state.
    for bottom in ["false", "true"] {
        for code in 0..81 {
            let mut n = code;
            let mut props = Compound::from([("bottom".into(), Tag::String(bottom.into()))]);
            for side in ["north", "east", "south", "west"] {
                props.insert(
                    side.into(),
                    Tag::String(["none", "low", "tall"][n % 3].into()),
                );
                n /= 3;
            }
            states.push(Tag::compound([
                ("id", Tag::String("minecraft:pale_moss_carpet".into())),
                ("properties", Tag::Compound(props)),
            ]));
        }
    }
    let registry = registry(&states);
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
    let byte_per_block = (BLOCKS.iter().copied())
        .chain(["minecraft:pale_moss_carpet"])
        .map(|name| (name.into(), Tag::Byte(0)))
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
    let tag = |name: &str, block: &str| (format!("minecraft:{name}"), vec![block.to_owned()]);
    let tag_below = |name: &str| SurvivalRule::TagBelow(format!("minecraft:{name}"));
    let survival = BlockSurvivalRegistry::new(
        registry,
        &properties,
        support.clone(),
        collision.clone(),
        &SurvivalDefinitions {
            rules: BTreeMap::from([
                (
                    "minecraft:dandelion".into(),
                    tag_below("supports_vegetation"),
                ),
                (
                    "minecraft:soul_fire".into(),
                    tag_below("soul_fire_base_blocks"),
                ),
                ("test:reed".into(), SurvivalRule::Always),
            ]),
            vegetation: BTreeSet::from(["minecraft:dandelion".into()]),
            declared_vegetation: BTreeSet::from(["test:reed".into()]),
            ..Default::default()
        },
        &BTreeMap::from([
            tag("supports_vegetation", "minecraft:dirt"),
            tag("soul_fire_base_blocks", "minecraft:soul_sand"),
        ]),
        &BTreeMap::new(),
    )
    .unwrap();
    Blocks {
        registry,
        properties,
        support,
        collision,
        survival,
    }
}

const POS: [i32; 3] = [0, 1, 0];
const BELOW: [i32; 3] = [0, 0, 0];
const NOTHING: [SurvivalAnswer; 3] = [Unanswered; 3];

/// The Parts' answers to the three survival questions and the order asked; None is a game without such Parts.
struct Level {
    blocks: BTreeMap<[i32; 3], BlockStateId>,
    air: BlockStateId,
    answers: Option<[SurvivalAnswer; 3]>,
    asked: Vec<&'static str>,
}
impl DynamicSupportWorld for Level {
    type Error = std::convert::Infallible;
    fn shulker_is_closed(&mut self, _: [i32; 3]) -> Result<Option<bool>, Self::Error> {
        Ok(None)
    }
    fn moving_piston_shape(&mut self, _: [i32; 3]) -> Result<Option<VoxelShape>, Self::Error> {
        Ok(None)
    }
}
impl DynamicCollisionWorld for Level {
    fn shulker_collision_state(
        &mut self,
        _: [i32; 3],
    ) -> Result<Option<ShulkerCollisionState>, Self::Error> {
        Ok(None)
    }
}
impl SurvivalWorld for Level {
    fn fluid_state(&mut self, _: [i32; 3]) -> Result<FluidState, Self::Error> {
        Ok(FluidState::EMPTY)
    }
    fn raw_brightness(&mut self, _: [i32; 3], _: i32) -> Result<i32, Self::Error> {
        Ok(0)
    }
    fn block_state(&mut self, pos: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        Ok(self.blocks.get(&pos).copied().unwrap_or(self.air))
    }
    fn asks_parts(&mut self) -> bool {
        self.answers.is_some()
    }
    fn part_can_survive(&mut self, _: BlockStateId, position: [i32; 3]) -> SurvivalAnswer {
        assert_eq!(position, POS);
        self.asked.push("can_survive");
        self.answers.unwrap()[0]
    }
    fn part_can_sustain_plant(
        &mut self,
        _: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
        facing: Direction,
    ) -> SurvivalAnswer {
        assert_eq!(
            (ground, ground_position, facing),
            (self.blocks[&BELOW], BELOW, Direction::Up)
        );
        self.asked.push("can_sustain_plant");
        self.answers.unwrap()[1]
    }
    fn part_may_place_on(
        &mut self,
        _: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
    ) -> SurvivalAnswer {
        assert_eq!((ground, ground_position), (self.blocks[&BELOW], BELOW));
        self.asked.push("may_place_on");
        self.answers.unwrap()[2]
    }
}

/// Whether `plant` survives on `ground` (None: no rule for the state), and which questions were asked.
fn survives(
    blocks: &Blocks,
    plant: &str,
    ground: &str,
    present: bool,
    answers: Option<[SurvivalAnswer; 3]>,
) -> (Option<bool>, Vec<&'static str>) {
    let plant = blocks.state(plant);
    let mut level = Level {
        blocks: BTreeMap::from([(BELOW, blocks.state(ground))]),
        air: blocks.state("minecraft:air"),
        answers,
        asked: Vec::new(),
    };
    if present {
        level.blocks.insert(POS, plant);
    }
    let survives = match blocks.survival.can_survive(&mut level, plant, POS) {
        Ok(survives) => Some(survives),
        Err(SurvivalError::Unsupported(state)) if state == plant => None,
        Err(error) => panic!("{error:?}"),
    };
    (survives, level.asked)
}

const ALL: [&str; 3] = ["can_survive", "can_sustain_plant", "may_place_on"];

#[test]
fn the_block_its_soil_then_the_plant_answer_before_the_rule() {
    let blocks = blocks();
    let on =
        |ground, answers| survives(&blocks, "minecraft:dandelion", ground, false, Some(answers));
    let (sand, dirt) = ("minecraft:sand", "minecraft:dirt");
    assert_eq!(on(sand, NOTHING), (Some(false), ALL.into()));
    assert_eq!(on(dirt, NOTHING), (Some(true), ALL.into()));
    let plant = |answer| [Unanswered, Unanswered, Answer(answer)];
    assert_eq!(on(sand, plant(true)), (Some(true), ALL.into()));
    assert_eq!(on(dirt, plant(false)), (Some(false), ALL.into()));
    let soil = |answer| [Unanswered, Answer(answer), Answer(!answer)];
    assert_eq!(on(sand, soil(true)), (Some(true), ALL[..2].to_vec()));
    assert_eq!(on(dirt, soil(false)), (Some(false), ALL[..2].to_vec()));
    let block = |answer| [Answer(answer), Answer(!answer), Answer(!answer)];
    assert_eq!(on(sand, block(true)), (Some(true), ALL[..1].to_vec()));
    assert_eq!(on(dirt, block(false)), (Some(false), ALL[..1].to_vec()));
}

#[test]
fn a_block_without_a_rule_is_its_parts_to_decide() {
    let blocks = blocks();
    let lily = |answers| survives(&blocks, "test:lily", "minecraft:sand", false, answers);
    for answer in [true, false] {
        let answers = [Answer(answer), Unanswered, Unanswered];
        assert_eq!(lily(Some(answers)), (Some(answer), ALL[..1].to_vec()));
    }
    // No answer leaves it without a rule, as it is without mods.
    assert_eq!(lily(Some(NOTHING)), (None, ALL[..1].to_vec()));
    assert_eq!(lily(None), (None, Vec::new()));
}

#[test]
fn without_survival_parts_only_the_rules_are_read() {
    let blocks = blocks();
    for (plant, ground, expected) in [
        ("minecraft:dandelion", "minecraft:dirt", true),
        ("minecraft:dandelion", "minecraft:sand", false),
        ("minecraft:soul_fire", "minecraft:soul_sand", true),
        ("minecraft:soul_fire", "minecraft:dirt", false),
    ] {
        assert_eq!(
            survives(&blocks, plant, ground, false, None),
            (Some(expected), Vec::new()),
            "{plant} on {ground}"
        );
    }
}

#[test]
fn a_disabled_rule_keeps_a_present_block_and_refuses_a_new_one() {
    let blocks = blocks();
    for question in 0..3 {
        let mut answers = NOTHING;
        answers[question] = Inert;
        for present in [true, false] {
            // The dirt would allow the plant: the rule is the disabled mod's all the same.
            let (survives, asked) = survives(
                &blocks,
                "minecraft:dandelion",
                "minecraft:dirt",
                present,
                Some(answers),
            );
            assert_eq!(survives, Some(present), "{}", ALL[question]);
            assert_eq!(asked, ALL[..=question]);
        }
    }
}

#[test]
fn declared_vegetation_stands_where_a_plant_does() {
    let blocks = blocks();
    let reed = |ground, answers| survives(&blocks, "test:reed", ground, false, answers).0;
    assert_eq!(reed("minecraft:dirt", None), Some(true));
    assert_eq!(reed("minecraft:sand", None), Some(false));
    let takes = [Unanswered, Unanswered, Answer(true)];
    assert_eq!(reed("minecraft:sand", Some(takes)), Some(true));
}

#[test]
fn a_block_that_only_checks_what_is_below_is_no_plant() {
    let blocks = blocks();
    let answers = [Unanswered, Answer(true), Answer(true)];
    assert_eq!(
        survives(
            &blocks,
            "minecraft:soul_fire",
            "minecraft:dirt",
            false,
            Some(answers)
        ),
        (Some(false), ALL[..1].to_vec())
    );
}
