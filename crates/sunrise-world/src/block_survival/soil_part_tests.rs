//! Soil (`part_can_sustain_plant`) survival parity tests for every non-vegetation and crop rule.
use super::*;
use crate::{
    block_collision::ShulkerCollisionState, collision::CachedCollisionRegistry,
    dynamic_support::DynamicSupportWorld, native_survival_hooks::SurvivalAnswer::*,
};
use std::{collections::VecDeque, sync::OnceLock};
use sunrise_core::{
    geometry::VoxelShape,
    nbt::{Compound, JavaString, Tag},
};

const POS: [i32; 3] = [0, 1, 0];
const BELOW: [i32; 3] = [0, 0, 0];
const ABOVE: [i32; 3] = [0, 2, 0];
const EAST: [i32; 3] = [1, 1, 0];
const NORTH: [i32; 3] = [0, 1, -1];

struct Fixture {
    registry: &'static BlockRegistry,
    survival: BlockSurvivalRegistry<'static>,
}

fn id(name: &str) -> BlockStateId {
    fixture()
        .registry
        .default_state(&format!("minecraft:{name}"))
        .unwrap()
}

fn prop(name: &str, key: &str, value: &str) -> BlockStateId {
    let (reg, full) = (fixture().registry, format!("minecraft:{name}"));
    (0..reg.len())
        .map(|i| BlockStateId(i as u32))
        .find(|&s| {
            let d = reg.state(s).unwrap();
            d.name == full && d.properties.get(key).map(String::as_str) == Some(value)
        })
        .unwrap()
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let mc = |n: &str| format!("minecraft:{n}");
        let (mut states, mut shape_ids) = (Vec::new(), Vec::new());
        let (mut defaults, mut block_flags) = (Compound::new(), Compound::new());
        let mut add = |name: &str, prop: Option<(&str, &str)>, shape: i32, flags: i8| {
            let key = JavaString::from(mc(name).as_str());
            defaults
                .entry(key.clone())
                .or_insert(Tag::Int(states.len() as i32));
            block_flags.entry(key.clone()).or_insert(Tag::Byte(flags));
            shape_ids.push(shape);
            states.push(match prop {
                None => Tag::String(key),
                Some((k, v)) => Tag::compound([
                    ("id", Tag::String(key)),
                    ("properties", Tag::compound([(k, Tag::String(v.into()))])),
                ]),
            });
        };
        // Flags: 1 = force_solid_on, 8 = liquid, 16 = can_occlude; shape 1 = full cube.
        for n in "stone sand dirt farmland end_stone mycelium jungle_log".split_whitespace() {
            add(n, None, 1, 17);
        }
        add("glass", None, 0, 1);
        add("mangrove_leaves", None, 1, 1);
        add("water", Some(("level", "0")), 0, 8);
        add("air", None, 0, 0);
        let mut rules = BTreeMap::new();
        {
            use SurvivalRule::*;
            for (n, r) in [
                ("cactus", Cactus),
                ("sugar_cane", SugarCane),
                ("bamboo", SupportsBamboo),
                ("bamboo_sapling", SupportsBamboo),
                ("chorus_plant", ChorusPlant),
                ("chorus_flower", ChorusFlower),
                ("big_dripleaf", BigDripleaf),
                ("big_dripleaf_stem", BigDripleafStem),
                ("wheat", Crop),
                ("brown_mushroom", Mushroom),
                ("sea_pickle", SeaPickle),
                ("kelp", GrowingPlant),
                ("kelp_plant", GrowingPlant),
            ] {
                add(n, None, 0, 0);
                rules.insert(mc(n), r);
            }
            for (n, props, r) in [
                ("cocoa", &[("facing", "east")][..], Cocoa),
                (
                    "mangrove_propagule",
                    &[("hanging", "false"), ("hanging", "true")],
                    MangrovePropagule,
                ),
                (
                    "pitcher_crop",
                    &[("half", "lower"), ("half", "upper")],
                    PitcherCrop,
                ),
                ("vine", &[("north", "true")], Vine),
            ] {
                for &p in props {
                    add(n, Some(p), 0, 0);
                }
                rules.insert(mc(n), r);
            }
        }

        let registry: &'static BlockRegistry = Box::leak(Box::new(
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states.clone())),
                ("defaults", Tag::Compound(defaults)),
            ]))
            .unwrap(),
        ));
        let tag = |c: Vec<i64>, occ: Vec<u8>, cube: i8, axes: i8, max: i32| {
            let a = Tag::LongArray(c);
            Tag::compound([
                ("x", a.clone()),
                ("y", a.clone()),
                ("z", a),
                ("occupied", Tag::ByteArray(occ)),
                ("cube", Tag::Byte(cube)),
                ("cube_axes", Tag::Byte(axes)),
                ("discrete_min", Tag::IntArray(vec![0; 3])),
                ("discrete_max", Tag::IntArray(vec![max; 3])),
            ])
        };
        let shape_list = Tag::List(vec![
            tag(vec![0], vec![], 0, 0, 0),
            tag(vec![0, 1.0f64.to_bits() as i64], vec![1], 1, 7, 1),
        ]);
        let shapes = |kind: Option<&str>| {
            let mut t = Compound::from([
                ("DataVersion".into(), Tag::Int(crate::DATA_VERSION)),
                ("states".into(), Tag::List(states.clone())),
                ("shapes".into(), shape_list.clone()),
                ("cached_shapes".into(), Tag::IntArray(shape_ids.clone())),
            ]);
            if let Some(k) = kind {
                t.insert("Kind".into(), Tag::String(k.into()));
            }
            Tag::Compound(t)
        };
        let (collisions, support) = (
            CachedCollisionRegistry::from_nbt(&shapes(None), registry).unwrap(),
            Arc::new(
                BlockSupportRegistry::from_nbt(&shapes(Some("block_support")), registry).unwrap(),
            ),
        );
        let properties = BlockPropertiesRegistry::from_nbt(
            &Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states.clone())),
                ("blocks", Tag::Compound(block_flags)),
                ("occlusion", shapes(None)),
            ]),
            &collisions,
        )
        .unwrap();
        let parse_tags = |spec: &str| -> BTreeMap<String, Vec<String>> {
            spec.split_whitespace()
                .map(|p| p.split_once('=').unwrap())
                .map(|(k, v)| (mc(k), vec![mc(v)]))
                .collect()
        };
        let survival = BlockSurvivalRegistry::new(
            registry,
            &properties,
            support,
            Arc::new(BlockCollisionRegistry::new(Arc::new(collisions)).unwrap()),
            &SurvivalDefinitions {
                rules,
                ..Default::default()
            },
            &parse_tags(
                "supports_cactus=sand supports_sugar_cane=sand supports_bamboo=dirt \
                 supports_chorus_plant=end_stone supports_chorus_flower=end_stone \
                 supports_big_dripleaf=dirt supports_cocoa=jungle_log supports_mangrove_propagule=dirt \
                 supports_hanging_mangrove_propagule=mangrove_leaves supports_crops=farmland \
                 overrides_mushroom_light_requirement=mycelium",
            ),
            &parse_tags("supports_sugar_cane_adjacently=water lava=lava"),
        )
        .unwrap();
        Fixture { registry, survival }
    })
}

struct SoilWorld {
    blocks: BTreeMap<[i32; 3], BlockStateId>,
    fluids: BTreeMap<[i32; 3], FluidState>,
    brightness: i32,
    asks_soil: bool,
    soil_answers: VecDeque<SurvivalAnswer>,
    default_soil: SurvivalAnswer,
    may_place_on: SurvivalAnswer,
    soil_asked: Vec<(BlockStateId, BlockStateId, [i32; 3], Direction)>,
    may_place_on_asked: Vec<(BlockStateId, BlockStateId, [i32; 3])>,
    block_reads: usize,
}

impl SoilWorld {
    fn new() -> Self {
        Self {
            blocks: BTreeMap::new(),
            fluids: BTreeMap::new(),
            brightness: 15,
            asks_soil: true,
            soil_answers: VecDeque::new(),
            default_soil: Unanswered,
            may_place_on: Unanswered,
            soil_asked: Vec::new(),
            may_place_on_asked: Vec::new(),
            block_reads: 0,
        }
    }
    fn on(below: &str) -> Self {
        let mut w = Self::new();
        w.set(BELOW, below);
        w
    }
    fn set(&mut self, pos: [i32; 3], name: &str) {
        self.blocks.insert(pos, id(name));
    }
    fn eval(&mut self, state: BlockStateId, soil: SurvivalAnswer) -> bool {
        self.default_soil = soil;
        self.soil_asked.clear();
        self.may_place_on_asked.clear();
        self.block_reads = 0;
        fixture().survival.can_survive(self, state, POS).unwrap()
    }
    fn eval_on(&mut self, below: &str, state: BlockStateId, soil: SurvivalAnswer) -> bool {
        self.set(BELOW, below);
        self.eval(state, soil)
    }
    fn no_soil(&mut self, state: BlockStateId, soil: SurvivalAnswer) -> bool {
        let ok = self.eval(state, soil);
        assert!(self.soil_asked.is_empty());
        ok
    }
    fn seq2(&mut self, below: &str, state: BlockStateId, answers: [SurvivalAnswer; 2]) -> bool {
        self.set(BELOW, below);
        self.soil_answers = VecDeque::from(answers);
        let ok = self.eval(state, Unanswered);
        assert_eq!(self.soil_asked.len(), 2);
        ok
    }
    fn assert_inert_at_pos(&mut self, state: BlockStateId, decoy: [i32; 3]) {
        self.blocks.insert(decoy, state);
        assert!(!self.eval(state, Inert));
        self.blocks.insert(POS, state);
        assert!(self.eval(state, Inert));
    }
    fn assert_silent_dark(&mut self, state: BlockStateId) {
        self.asks_soil = false;
        self.brightness = 0;
        assert!(!self.eval(state, Unanswered));
        assert_eq!(self.block_reads, 0);
    }
    fn assert_soil(&self, state: BlockStateId, ground: &str, pos: [i32; 3], face: Direction) {
        assert_eq!(self.soil_asked, [(state, id(ground), pos, face)]);
    }
}

impl DynamicSupportWorld for SoilWorld {
    type Error = std::convert::Infallible;
    fn shulker_is_closed(&mut self, _: [i32; 3]) -> Result<Option<bool>, Self::Error> {
        Ok(None)
    }
    fn moving_piston_shape(&mut self, _: [i32; 3]) -> Result<Option<VoxelShape>, Self::Error> {
        Ok(None)
    }
}
impl DynamicCollisionWorld for SoilWorld {
    fn shulker_collision_state(
        &mut self,
        _: [i32; 3],
    ) -> Result<Option<ShulkerCollisionState>, Self::Error> {
        Ok(None)
    }
}
impl SurvivalWorld for SoilWorld {
    fn fluid_state(&mut self, pos: [i32; 3]) -> Result<FluidState, Self::Error> {
        Ok(self.fluids.get(&pos).copied().unwrap_or(FluidState::EMPTY))
    }
    fn raw_brightness(&mut self, _: [i32; 3], _: i32) -> Result<i32, Self::Error> {
        Ok(self.brightness)
    }
    fn block_state(&mut self, pos: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        self.block_reads += 1;
        Ok(self.blocks.get(&pos).copied().unwrap_or_else(|| id("air")))
    }
    fn asks_parts(&mut self) -> bool {
        true
    }
    fn asks_can_sustain_plant(&mut self) -> bool {
        self.asks_soil
    }
    fn part_can_sustain_plant(
        &mut self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
        facing: Direction,
    ) -> SurvivalAnswer {
        assert!(self.asks_soil);
        self.soil_asked
            .push((state, ground, ground_position, facing));
        self.soil_answers.pop_front().unwrap_or(self.default_soil)
    }
    fn part_may_place_on(
        &mut self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_position: [i32; 3],
    ) -> SurvivalAnswer {
        self.may_place_on_asked
            .push((state, ground, ground_position));
        self.may_place_on
    }
}

#[test]
fn cactus_sugar_cane_and_bamboo_soil_rules() {
    // Cactus: soil yes/no, liquid-above bypassed by soil yes, horizontal solid wins before soil.
    let cactus = id("cactus");
    let mut w = SoilWorld::on("stone");
    assert!(!w.eval(cactus, Unanswered));
    w.assert_soil(cactus, "stone", BELOW, Direction::Up);
    assert!(w.eval(cactus, Answer(true)));
    assert!(!w.eval_on("sand", cactus, Answer(false)));
    w.set(ABOVE, "water");
    assert!(!w.eval(cactus, Unanswered));
    assert!(w.eval(cactus, Answer(true)));
    w.set(EAST, "stone");
    assert!(!w.no_soil(cactus, Answer(true)));

    // Sugar cane: same-block wins before soil; soil yes skips water; soil no rejects with water.
    let cane = id("sugar_cane");
    let mut w = SoilWorld::on("sand");
    assert!(!w.eval(cane, Unanswered));
    assert!(w.eval(cane, Answer(true)));
    w.assert_soil(cane, "sand", BELOW, Direction::Up);
    w.fluids.insert([1, 0, 0], FluidState::WATER);
    assert!(!w.eval(cane, Answer(false)));
    assert!(w.eval(cane, Unanswered));
    w.set(BELOW, "sugar_cane");
    assert!(w.no_soil(cane, Answer(false)));

    // Bamboo and sapling: soil yes/no/none.
    for p in [id("bamboo"), id("bamboo_sapling")] {
        let mut w = SoilWorld::on("dirt");
        assert!(w.eval(p, Unanswered) && !w.eval(p, Answer(false)));
        assert!(!w.eval_on("stone", p, Unanswered) && w.eval(p, Answer(true)));
        w.assert_soil(p, "stone", BELOW, Direction::Up);
    }
}

#[test]
fn chorus_and_big_dripleaf_soil_rules() {
    let (plant, flower) = (id("chorus_plant"), id("chorus_flower"));
    // Chorus plant: below soil yes/no; horizontal neighbor check preserved and never asks soil.
    let mut w = SoilWorld::on("stone");
    assert!(w.eval(plant, Answer(true)));
    w.assert_soil(plant, "stone", BELOW, Direction::Up);
    assert!(!w.eval_on("end_stone", plant, Answer(false)));
    w.set(BELOW, "air");
    w.set(EAST, "chorus_plant");
    w.set([1, 0, 0], "end_stone");
    assert!(w.no_soil(plant, Answer(false)));
    w.set([1, 0, 0], "stone");
    assert!(!w.eval(plant, Answer(false)));
    w.assert_soil(plant, "air", BELOW, Direction::Up);

    // Chorus flower: soil yes/no before end_stone, air, or horizontal stalk checks.
    let mut w = SoilWorld::on("stone");
    assert!(!w.eval(flower, Unanswered) && w.eval(flower, Answer(true)));
    assert!(!w.eval_on("end_stone", flower, Answer(false)));
    w.set(EAST, "chorus_plant");
    assert!(w.eval_on("air", flower, Unanswered) && !w.eval(flower, Answer(false)));

    // BigDripleaf asks soil; BigDripleafStem never asks soil.
    let (leaf, stem) = (id("big_dripleaf"), id("big_dripleaf_stem"));
    let mut w = SoilWorld::on("stone");
    assert!(!w.eval(leaf, Unanswered) && w.eval(leaf, Answer(true)));
    w.assert_soil(leaf, "stone", BELOW, Direction::Up);
    assert!(!w.eval_on("big_dripleaf_stem", leaf, Answer(false)));
    w.set(ABOVE, "big_dripleaf");
    assert!(!w.eval_on("stone", stem, Answer(true)) && w.soil_asked.is_empty());
    assert!(w.eval_on("big_dripleaf_stem", stem, Answer(false)) && w.soil_asked.is_empty());
}

#[test]
fn cocoa_and_mangrove_propagule_faces_and_inert_positions() {
    let cocoa = prop("cocoa", "facing", "east");
    let mut w = SoilWorld::new();
    w.set(EAST, "jungle_log");
    assert!(w.eval(cocoa, Unanswered));
    w.assert_soil(cocoa, "jungle_log", EAST, Direction::West);
    assert!(!w.eval(cocoa, Answer(false)));
    w.set(EAST, "stone");
    assert!(w.eval(cocoa, Answer(true)));
    w.assert_inert_at_pos(cocoa, [1, 2, 0]);

    // Hanging propagule asks Down on ABOVE, skips may_place_on, and inert checks POS.
    let hanging = prop("mangrove_propagule", "hanging", "true");
    let standing = prop("mangrove_propagule", "hanging", "false");
    let mut w = SoilWorld::new();
    w.set(ABOVE, "mangrove_leaves");
    w.may_place_on = Answer(false);
    assert!(w.eval(hanging, Unanswered));
    w.assert_soil(hanging, "mangrove_leaves", ABOVE, Direction::Down);
    assert!(w.may_place_on_asked.is_empty() && !w.eval(hanging, Answer(false)));
    w.set(ABOVE, "stone");
    assert!(w.eval(hanging, Answer(true)));
    w.assert_inert_at_pos(hanging, [0, 3, 0]);

    // Standing propagule asks Up on BELOW and falls through to may_place_on.
    let mut w = SoilWorld::on("stone");
    w.may_place_on = Answer(true);
    assert!(w.eval(standing, Unanswered));
    w.assert_soil(standing, "stone", BELOW, Direction::Up);
    assert_eq!(w.may_place_on_asked, [(standing, id("stone"), BELOW)]);
}

#[test]
fn crop_and_pitcher_crop_pre_light_re_query_and_silent_soil() {
    let wheat = id("wheat");
    let mut w = SoilWorld::on("stone");
    w.brightness = 0;
    assert!(!w.eval(wheat, Unanswered) && w.soil_asked.len() == 1);
    assert!(w.eval(wheat, Answer(true)));
    w.brightness = 15;
    assert!(!w.eval_on("farmland", wheat, Answer(false)));
    assert!(!w.seq2("farmland", wheat, [Unanswered, Answer(false)]));
    assert!(w.seq2("stone", wheat, [Unanswered, Answer(true)]));
    w.assert_silent_dark(wheat);

    // PitcherCrop: dark lower needs explicit yes or present-block inert; lit lower asks twice.
    let (lower, upper) = (
        prop("pitcher_crop", "half", "lower"),
        prop("pitcher_crop", "half", "upper"),
    );
    let mut w = SoilWorld::on("farmland");
    w.brightness = 0;
    assert!(
        !w.eval(lower, Unanswered) && w.eval(lower, Answer(true)) && !w.eval(lower, Answer(false))
    );
    w.assert_inert_at_pos(lower, [9, 9, 9]);
    w.blocks.remove(&POS);
    w.brightness = 15;
    assert!(w.seq2("stone", lower, [Answer(false), Answer(true)]));
    assert!(!w.seq2("farmland", lower, [Answer(true), Answer(false)]));
    w.blocks.insert(BELOW, lower);
    assert!(w.eval(upper, Answer(false)) && w.soil_asked == [(upper, lower, BELOW, Direction::Up)]);
    assert!(!w.eval_on("stone", upper, Answer(true)));
    w.assert_silent_dark(lower);
}

#[test]
fn mushroom_sea_pickle_and_non_soil_plants() {
    let mushroom = id("brown_mushroom");
    let mut w = SoilWorld::on("mycelium");
    for soil in [Answer(false), Inert] {
        assert!(w.eval(mushroom, soil));
        w.assert_soil(mushroom, "mycelium", BELOW, Direction::Up);
    }
    w.brightness = 15;
    assert!(w.eval_on("glass", mushroom, Answer(true)));
    w.brightness = 0;
    assert!(!w.eval_on("stone", mushroom, Answer(false)));
    assert!(w.eval(mushroom, Unanswered) && w.soil_asked.len() == 1);
    assert_eq!(w.may_place_on_asked, [(mushroom, id("stone"), BELOW)]);
    assert!(!w.eval_on("glass", mushroom, Unanswered));
    w.may_place_on = Answer(true);
    assert!(w.eval(mushroom, Unanswered) && w.soil_asked.len() == 1);

    // SeaPickle asks part_may_place_on only; GrowingPlant (kelp) and Vine never ask soil.
    let pickle = id("sea_pickle");
    let mut w = SoilWorld::on("stone");
    assert!(w.no_soil(pickle, Answer(false)));
    assert_eq!(w.may_place_on_asked, [(pickle, id("stone"), BELOW)]);
    w.may_place_on = Answer(false);
    assert!(!w.no_soil(pickle, Answer(true)));
    w.may_place_on = Answer(true);
    assert!(w.eval_on("glass", pickle, Answer(false)) && w.soil_asked.is_empty());
    assert!(w.eval_on("stone", id("kelp"), Answer(false)) && w.soil_asked.is_empty());
    w.set(NORTH, "stone");
    assert!(w.no_soil(id("vine"), Answer(false)));
}
