//! Soil and plant support rules over an in-memory level.
use super::tests::{TestLevel, fixture};
use super::*;

/// Uses prepared client resources, as `tests` does.
#[test]
#[ignore = "daily"]
fn a_soils_answer_comes_before_the_plants_may_place_on() {
    use std::cell::RefCell;

    /// A level whose soil answers `canSustainPlant` for one block, and whose plant answers
    /// `mayPlaceOn`, recording what the soil was asked.
    struct Soil {
        inner: TestLevel,
        b: &'static Behaviours,
        /// A soil block and its answer.
        soil: Option<(BlockId, bool)>,
        /// A plant and the one block its own `mayPlaceOn` allows.
        plant: Option<(BlockId, BlockId)>,
        asked: RefCell<Vec<(BlockId, BlockId, BlockPos)>>,
    }
    impl BlockEntityNeighbors for Soil {}

    impl LevelAccess for Soil {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.inner.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LevelRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn before_can_sustain_plant(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            query: SoilQuery,
            sustains: &mut Option<bool>,
        ) -> bool {
            self.asked.borrow_mut().push((
                self.b.block(query.plant),
                self.b.block(query.ground),
                query.ground_pos,
            ));
            if let Some((soil, answer)) = self.soil
                && self.b.block(query.ground) == soil
            {
                *sustains = Some(answer);
            }
            false
        }
        fn asks_can_sustain_plant(&self) -> bool {
            true
        }
        fn before_may_place_on(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            ground: BlockStateId,
            _ground_pos: BlockPos,
            may: &mut Option<bool>,
        ) -> bool {
            if let Some((plant, on)) = self.plant
                && self.b.block(state) == plant
            {
                *may = Some(self.b.block(ground) == on);
            }
            false
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (dandelion, stone, grass, cobblestone) = (
        state("minecraft:dandelion"),
        state("minecraft:stone"),
        state("minecraft:grass_block"),
        state("minecraft:cobblestone"),
    );
    let mut level = Soil {
        inner: TestLevel::new(b),
        b,
        soil: None,
        plant: None,
        asked: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Soil, ticks: &mut Ticks| {
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: sunrise_core::geometry::Vec3::new(1.5, 2.0, 1.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
                rotation: None,
            },
            item: "minecraft:dandelion".into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };

    // Default: no soil answers, so vanilla's rule runs. A dandelion stands on grass and not on stone.
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    // The soil is asked for the plant above it, at its own position.
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((b.block(dandelion), b.block(stone), ground))
    );
    assert_eq!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Failed,
        "no answer from the soil refuses the dandelion on stone"
    );

    // Allow: the soil lets the dandelion stand on stone, so it is placed there.
    level.soil = Some((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert!(matches!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), dandelion);
    // A soil that answers for stone leaves other soil to vanilla.
    level.set_raw(pos, b.air());
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, cobblestone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));

    // Deny: the soil refuses a dandelion on grass, where vanilla allows it.
    level.soil = Some((b.block(grass), false));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
    // A planted dandelion pops off when its ground turns to a soil that refuses it.
    level.soil = None;
    level.set_raw(pos, dandelion);
    level.soil = Some((b.block(grass), false));
    level.set_raw(ground, stone);
    b.set_block(&mut level, &mut ticks, ground, grass, flags::UPDATE_ALL);
    assert_eq!(level.block_state(pos), b.air());

    // The soil's answer comes before the plant's own: the plant allows only stone, the soil
    // refuses stone and allows grass, and the soil's answer wins both ways.
    level.set_raw(pos, b.air());
    level.plant = Some((b.block(dandelion), b.block(stone)));
    level.soil = Some((b.block(stone), false));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.soil = Some((b.block(grass), true));
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    // With no answer from that soil the plant's `mayPlaceOn` decides.
    level.soil = Some((b.block(cobblestone), true));
    level.set_raw(ground, stone);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
}

#[test]
fn piston_settlement_keeps_a_plant_with_an_inert_support_part() {
    struct InertSupport {
        level: TestLevel,
        plant: BlockStateId,
        soil: BlockStateId,
        on_soil: bool,
    }
    impl BlockEntityNeighbors for InertSupport {}
    impl LevelAccess for InertSupport {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.level.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.level.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.level.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LevelRandom {
            self.level.random()
        }
        fn game_time(&self) -> i64 {
            self.level.game_time()
        }
        fn before_can_sustain_plant(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            query: SoilQuery,
            _: &mut Option<bool>,
        ) -> bool {
            self.on_soil && query.plant == self.plant && query.ground == self.soil
        }
        fn asks_can_sustain_plant(&self) -> bool {
            true
        }
        fn before_may_place_on(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            _: BlockStateId,
            _: BlockPos,
            _: &mut Option<bool>,
        ) -> bool {
            !self.on_soil && state == self.plant
        }
    }

    let b = data::inert_support_fixture();
    let state = |name| b.default_of(b.table.block_by_name(name).unwrap());
    let plant = state("test:plant");
    let soil = state("test:soil");
    let moving = state("minecraft:moving_piston");
    let pos = BlockPos::new(1, 2, 1);
    for on_soil in [true, false] {
        let mut level = InertSupport {
            level: TestLevel::new(&b),
            plant,
            soil,
            on_soil,
        };
        let mut ticks = Ticks::new(0);
        ticks.add_empty_chunk(pos.chunk()).unwrap();
        level.set_raw(pos.offset(0, -1, 0), soil);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));

        level.set_raw(pos, moving);
        ticks.load_moving_piston(
            pos,
            MovingPiston {
                moved_state: plant,
                direction: Direction::East,
                extending: true,
                source: false,
                progress: 1.0,
                progress_o: 0.5,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        );
        b.tick_block_entities(&mut level, &mut ticks);
        assert_eq!(
            level.block_state(pos),
            plant,
            "inert Part on soil: {on_soil}"
        );
    }
}

/// A level whose soils answer `canSustainPlant` by block, recording every question: the
/// plant, the soil, the soil's position and its face towards the plant. A soil in `inert`
/// gives the disabled-owner inert signal instead of an answer. `listening` is whether a soil
/// Part is subscribed, and `reads` counts block reads.
struct Soils {
    inner: TestLevel,
    b: &'static Behaviours,
    answers: Vec<(BlockId, bool)>,
    inert: Vec<BlockId>,
    asked: std::cell::RefCell<Vec<(BlockId, BlockId, BlockPos, Direction)>>,
    listening: bool,
    reads: std::cell::Cell<usize>,
}
impl BlockEntityNeighbors for Soils {}
impl LevelAccess for Soils {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.reads.set(self.reads.get() + 1);
        self.inner.block_state(pos)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        self.inner.set_raw(pos, state)
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.inner.is_loaded(pos)
    }
    fn random(&mut self) -> &mut LevelRandom {
        self.inner.random()
    }
    fn game_time(&self) -> i64 {
        self.inner.game_time()
    }
    fn emit(&mut self, event: LevelEvent) {
        self.inner.emit(event);
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        self.inner.block_light(pos)
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        self.inner.sky_light(pos)
    }
    fn before_can_sustain_plant(
        &self,
        _: &Ticks,
        _: Option<&PreviewBlocks>,
        query: SoilQuery,
        sustains: &mut Option<bool>,
    ) -> bool {
        let soil = self.b.block(query.ground);
        self.asked.borrow_mut().push((
            self.b.block(query.plant),
            soil,
            query.ground_pos,
            query.facing,
        ));
        if self.inert.contains(&soil) {
            return true;
        }
        if let Some(&(_, answer)) = self.answers.iter().find(|(block, _)| *block == soil) {
            *sustains = Some(answer);
        }
        false
    }
    fn asks_can_sustain_plant(&self) -> bool {
        self.listening
    }
}

fn soils(f: &'static super::tests::Fixture) -> (Soils, Ticks) {
    let mut ticks = Ticks::new(0);
    for x in -1..=1 {
        for z in -1..=1 {
            ticks.add_empty_chunk(ChunkPos::new(x, z)).unwrap();
        }
    }
    let level = Soils {
        inner: TestLevel::new(&f.behaviours),
        b: &f.behaviours,
        answers: Vec::new(),
        inert: Vec::new(),
        asked: std::cell::RefCell::new(Vec::new()),
        listening: true,
        reads: std::cell::Cell::new(0),
    };
    (level, ticks)
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_sugar_cane_cactus_bamboo_and_chorus_before_their_own_rules() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, sand, grass, end_stone, water) = (
        state("minecraft:stone"),
        state("minecraft:sand"),
        state("minecraft:grass_block"),
        state("minecraft:end_stone"),
        state("minecraft:water"),
    );
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    // Each plant with a soil vanilla allows it on.
    for (plant, allowed) in [
        ("minecraft:cactus", sand),
        ("minecraft:bamboo", grass),
        ("minecraft:bamboo_sapling", grass),
        ("minecraft:chorus_plant", end_stone),
        ("minecraft:chorus_flower", end_stone),
    ] {
        let plant = state(plant);
        level.answers.clear();
        // Default: no soil answers, so vanilla's rule runs.
        level.set_raw(ground, allowed);
        assert!(b.can_survive(&mut level, &mut ticks, pos, plant));
        level.set_raw(ground, stone);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));
        // The soil is asked for the plant above it, at its own position, for its top face.
        assert_eq!(
            level.asked.borrow().last().copied(),
            Some((b.block(plant), b.block(stone), ground, Direction::Up))
        );
        // Allow: stone holds the plant, where vanilla refuses it.
        level.answers.push((b.block(stone), true));
        assert!(b.can_survive(&mut level, &mut ticks, pos, plant));
        // Deny: the soil vanilla allows refuses it.
        level.answers.push((b.block(allowed), false));
        level.set_raw(ground, allowed);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));
    }

    let cane = state("minecraft:sugar_cane");
    level.answers.clear();
    level.set_raw(ground, sand);
    assert!(
        !b.can_survive(&mut level, &mut ticks, pos, cane),
        "no water beside"
    );
    // Allow: the soil holds sugar cane with no water beside it.
    level.answers.push((b.block(sand), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));
    // Deny: the soil refuses it with water beside it, where vanilla allows it.
    level.set_raw(BlockPos::new(2, 1, 1), water);
    level.answers = vec![(b.block(sand), false)];
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cane));
    level.answers.clear();
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));
    // Sugar cane on sugar cane stands before the soil is asked.
    level.set_raw(ground, cane);
    level.answers.push((b.block(cane), false));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));

    // A soil's yes also skips the cactus's liquid-above check, which refuses it on sand.
    let cactus = state("minecraft:cactus");
    level.set_raw(BlockPos::new(2, 1, 1), b.air());
    level.set_raw(ground, sand);
    level.set_raw(BlockPos::new(1, 3, 1), water);
    level.answers.clear();
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cactus));
    level.answers.push((b.block(sand), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cactus));
    // A cactus beside a solid block falls before its soil is asked.
    level.set_raw(BlockPos::new(1, 2, 2), stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cactus));
}

#[test]
#[ignore = "daily"]
fn a_cocoa_pod_asks_the_log_it_hangs_on_for_its_face() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, log) = (state("minecraft:stone"), state("minecraft:jungle_log"));
    let cocoa = b
        .table
        .set_dir(state("minecraft:cocoa"), b.props.facing, Direction::East);
    let (mut level, mut ticks) = soils(f);
    let pos = BlockPos::new(1, 2, 1);
    let log_pos = BlockPos::new(2, 2, 1);
    level.set_raw(log_pos, log);
    assert!(b.can_survive(&mut level, &mut ticks, pos, cocoa));
    // The log east of the pod is asked for its west face, the one the pod hangs on.
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((b.block(cocoa), b.block(log), log_pos, Direction::West))
    );
    level.answers.push((b.block(log), false));
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cocoa));
    level.set_raw(log_pos, stone);
    level.answers.clear();
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cocoa));
    level.answers.push((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cocoa));
}

#[test]
#[ignore = "daily"]
fn a_soil_that_says_yes_keeps_wheat_and_a_pitcher_crop_in_the_dark() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let farmland = state("minecraft:farmland");
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    level.set_raw(ground, farmland);
    for crop in ["minecraft:wheat", "minecraft:pitcher_crop"] {
        let crop = state(crop);
        level.answers.clear();
        level.inner.sky_light = None;
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        // Too dark for vanilla: the crop falls unless its soil says yes.
        level.inner.sky_light = Some(0);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
        level.answers.push((b.block(farmland), true));
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        // A soil that refuses it removes it in full light too.
        level.answers = vec![(b.block(farmland), false)];
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
        level.inner.sky_light = None;
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
    }
}

#[test]
#[ignore = "daily"]
fn a_crop_reads_its_ground_for_the_soil_only_when_a_soil_part_listens() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let farmland = state("minecraft:farmland");
    let (mut level, mut ticks) = soils(f);
    let pos = BlockPos::new(1, 2, 1);
    level.set_raw(BlockPos::new(1, 1, 1), farmland);
    for name in ["minecraft:wheat", "minecraft:pitcher_crop"] {
        let crop = state(name);
        level.listening = false;
        level.inner.sky_light = Some(0);
        level.reads.set(0);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
        assert_eq!(
            level.reads.get(),
            0,
            "{name}: in the dark only the light is read"
        );
        level.inner.sky_light = None;
        level.reads.set(0);
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        assert_eq!(
            level.reads.get(),
            1,
            "{name}: in light the ground is read once"
        );
        // A listening soil is asked by the crop's own rule and again by its vegetation rule.
        level.listening = true;
        level.asked.borrow_mut().clear();
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        assert_eq!(level.asked.borrow().len(), 2, "{name}");
    }
}

#[test]
#[ignore = "daily"]
fn bamboo_placed_on_a_soil_that_says_yes_starts_as_a_sapling() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, grass) = (state("minecraft:stone"), state("minecraft:grass_block"));
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Soils, ticks: &mut Ticks| {
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: sunrise_core::geometry::Vec3::new(1.5, 2.0, 1.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
                rotation: None,
            },
            item: "minecraft:bamboo".into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };
    level.set_raw(ground, stone);
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
    level.answers.push((b.block(stone), true));
    assert!(matches!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), state("minecraft:bamboo_sapling"));
    // A soil that refuses bamboo where vanilla plants it.
    level.set_raw(pos, b.air());
    level.set_raw(ground, grass);
    level.answers = vec![(b.block(grass), false)];
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
}

#[test]
#[ignore = "daily"]
fn a_chorus_plant_joins_down_to_a_soil_that_says_yes() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, end_stone, plant) = (
        state("minecraft:stone"),
        state("minecraft:end_stone"),
        state("minecraft:chorus_plant"),
    );
    let down = |state: BlockStateId| b.table.bool(state, b.props.down);
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);

    // `getStateWithConnections`: only a yes adds the connection.
    level.set_raw(ground, stone);
    let joined = |level: &mut Soils, ticks: &mut Ticks| {
        down(
            b.sim(level, ticks)
                .chorus_plant_with_connections(pos, plant),
        )
    };
    assert!(!joined(&mut level, &mut ticks));
    level.answers.push((b.block(stone), true));
    assert!(joined(&mut level, &mut ticks));
    level.set_raw(ground, end_stone);
    level.answers = vec![(b.block(end_stone), false)];
    assert!(
        joined(&mut level, &mut ticks),
        "the tag still joins end stone"
    );

    // `updateShape` from below: the soil's answer decides either way. The plant leans on a
    // stalk beside it that stands on end stone, so it survives a refusal under it.
    level.set_raw(BlockPos::new(2, 2, 1), plant);
    level.set_raw(BlockPos::new(2, 1, 1), end_stone);
    level.set_raw(pos, plant);
    let shaped = |level: &mut Soils, ticks: &mut Ticks, below: BlockStateId| {
        down(
            b.sim(level, ticks)
                .update_shape(plant, pos, Direction::Down, ground, below),
        )
    };
    assert!(!shaped(&mut level, &mut ticks, end_stone));
    // NeoForge asks the neighbour's state at the position below it, for its top face.
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((
            b.block(plant),
            b.block(end_stone),
            BlockPos::new(1, 0, 1),
            Direction::Up
        ))
    );
    level.answers.clear();
    assert!(shaped(&mut level, &mut ticks, end_stone));
    level.set_raw(ground, stone);
    assert!(!shaped(&mut level, &mut ticks, stone));
    level.answers.push((b.block(stone), true));
    assert!(shaped(&mut level, &mut ticks, stone));
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_whether_it_counts_toward_a_crops_growth_speed() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (wheat, stone, farmland) = (
        state("minecraft:wheat"),
        state("minecraft:stone"),
        state("minecraft:farmland"),
    );
    let (mut level, mut ticks) = soils(f);
    let crop = BlockPos::new(0, 2, 0);
    let under = BlockPos::new(0, 1, 0);
    for x in -1..=1 {
        for z in -1..=1 {
            level.set_raw(under.offset(x, 0, z), stone);
        }
    }
    level.set_raw(crop, wheat);
    let speed =
        |level: &mut Soils, ticks: &mut Ticks| b.sim(level, ticks).crop_growth_speed(wheat, crop);
    // Stone under and around the wheat counts for nothing: speed 1.
    assert_eq!(speed(&mut level, &mut ticks), 1.0);
    // Every block under and around the crop is asked for the wheat, for its top face.
    assert!(level.asked.borrow().contains(&(
        b.block(wheat),
        b.block(stone),
        under.offset(1, 0, -1),
        Direction::Up
    )));
    // A stone that holds the crop counts as dry soil: 1 under it, a quarter around it.
    level.answers.push((b.block(stone), true));
    assert_eq!(speed(&mut level, &mut ticks), 1.0 + 1.0 + 8.0 * 0.25);
    // Dry farmland under the wheat counts 1, unless it refuses the crop.
    level.answers.clear();
    level.set_raw(under, farmland);
    assert_eq!(speed(&mut level, &mut ticks), 2.0);
    level.answers.push((b.block(farmland), false));
    assert_eq!(speed(&mut level, &mut ticks), 1.0);
}

/// Drives a chorus flower's random tick at `pos` on a fresh level built by `build` and says
/// whether it grew upwards (a flower above it). The level's random source starts at the same
/// seed each time, so its first draw is Java's `new Random(42)`: `nextInt(4)` is 2 and
/// `nextInt(5)` is 0.
fn chorus_flower_grows_up(
    f: &'static super::tests::Fixture,
    pos: BlockPos,
    build: impl FnOnce(&mut Soils),
) -> bool {
    let b = &f.behaviours;
    let flower = f.registry.default_state("minecraft:chorus_flower").unwrap();
    let (mut level, mut ticks) = soils(f);
    build(&mut level);
    level.set_raw(pos, flower);
    b.sim(&mut level, &mut ticks).random_tick_block(flower, pos);
    b.is_block(level.block_state(pos.offset(0, 1, 0)), b.block(flower))
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_whether_a_chorus_flower_on_it_grows_up() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, end_stone) = (state("minecraft:stone"), state("minecraft:end_stone"));
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let grows = |soil: BlockStateId, answer: Option<bool>| {
        chorus_flower_grows_up(f, pos, |level| {
            level.set_raw(ground, soil);
            level
                .answers
                .extend(answer.map(|answer| (b.block(soil), answer)));
        })
    };
    // Vanilla: a flower on end stone grows up; on stone, below it is neither air nor support.
    assert!(grows(end_stone, None));
    assert!(!grows(stone, None));
    assert!(grows(stone, Some(true)));
    assert!(!grows(end_stone, Some(false)));
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_under_a_chorus_stalk_is_its_support_block() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, end_stone, plant) = (
        state("minecraft:stone"),
        state("minecraft:end_stone"),
        state("minecraft:chorus_plant"),
    );
    // A flower on a two-plant stalk grows up when `height <= nextInt(support ? 5 : 4)`: with
    // the seed's first draws, only without a support block (2 <= 2, not 2 <= 0).
    let pos = BlockPos::new(1, 4, 1);
    let grows = |soil: BlockStateId, answer: Option<bool>, inert: bool| {
        chorus_flower_grows_up(f, pos, |level| {
            level.set_raw(BlockPos::new(1, 1, 1), soil);
            level.set_raw(BlockPos::new(1, 2, 1), plant);
            level.set_raw(BlockPos::new(1, 3, 1), plant);
            level
                .answers
                .extend(answer.map(|answer| (b.block(soil), answer)));
            if inert {
                level.inert.push(b.block(soil));
            }
        })
    };
    assert!(
        !grows(end_stone, None, false),
        "end stone supports the stalk"
    );
    assert!(grows(stone, None, false));
    assert!(!grows(stone, Some(true), false));
    assert!(grows(end_stone, Some(false), false));
    // A disabled owner's inert soil leaves the tag's answer here.
    assert!(!grows(end_stone, None, true));
}

#[test]
#[ignore = "daily"]
fn an_inert_soil_leaves_a_crops_growth_speed_to_the_tag() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (wheat, farmland) = (state("minecraft:wheat"), state("minecraft:farmland"));
    let (mut level, mut ticks) = soils(f);
    let crop = BlockPos::new(0, 2, 0);
    let under = BlockPos::new(0, 1, 0);
    for x in -1..=1 {
        for z in -1..=1 {
            level.set_raw(under.offset(x, 0, z), farmland);
        }
    }
    level.set_raw(crop, wheat);
    level.inert.push(b.block(farmland));
    // Dry farmland all round: 1, plus 1 under the wheat, plus a quarter for each of the 8.
    assert_eq!(
        b.sim(&mut level, &mut ticks).crop_growth_speed(wheat, crop),
        1.0 + 1.0 + 8.0 * 0.25
    );
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_a_mushroom_before_its_light_and_after_its_override_tag() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, mycelium, mushroom) = (
        state("minecraft:stone"),
        state("minecraft:mycelium"),
        state("minecraft:brown_mushroom"),
    );
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    level.set_raw(ground, stone);
    // Full light: vanilla refuses a mushroom on stone, a soil that says yes keeps it.
    assert!(!b.can_survive(&mut level, &mut ticks, pos, mushroom));
    level.answers.push((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, mushroom));
    // In the dark, the soil is asked once, then the mushroom's own `mayPlaceOn` decides.
    level.answers.clear();
    level.inner.sky_light = Some(0);
    let asked = level.asked.borrow().len();
    assert!(b.can_survive(&mut level, &mut ticks, pos, mushroom));
    assert_eq!(level.asked.borrow().len(), asked + 1);
    level.answers.push((b.block(stone), false));
    assert!(!b.can_survive(&mut level, &mut ticks, pos, mushroom));
    // The light override tag comes before the soil's answer.
    level.inner.sky_light = None;
    level.set_raw(ground, mycelium);
    level.answers = vec![(b.block(mycelium), false)];
    assert!(b.can_survive(&mut level, &mut ticks, pos, mushroom));
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_a_big_dripleaf_and_a_hanging_mangrove_propagule() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, stem, leaf, leaves) = (
        state("minecraft:stone"),
        state("minecraft:big_dripleaf_stem"),
        state("minecraft:big_dripleaf"),
        state("minecraft:mangrove_leaves"),
    );
    let propagule = b
        .table
        .set_bool(state("minecraft:mangrove_propagule"), b.props.hanging, true);
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let roof = BlockPos::new(1, 3, 1);

    level.set_raw(ground, stem);
    assert!(b.can_survive(&mut level, &mut ticks, pos, leaf));
    level.answers.push((b.block(stem), false));
    assert!(!b.can_survive(&mut level, &mut ticks, pos, leaf));
    level.set_raw(ground, stone);
    level.answers.clear();
    assert!(!b.can_survive(&mut level, &mut ticks, pos, leaf));
    level.answers.push((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, leaf));

    // A hanging propagule asks the block above it, for that block's bottom face.
    level.answers.clear();
    level.set_raw(roof, leaves);
    assert!(b.can_survive(&mut level, &mut ticks, pos, propagule));
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((b.block(propagule), b.block(leaves), roof, Direction::Down))
    );
    level.answers.push((b.block(leaves), false));
    assert!(!b.can_survive(&mut level, &mut ticks, pos, propagule));
    level.set_raw(roof, stone);
    level.answers = vec![(b.block(stone), true)];
    assert!(b.can_survive(&mut level, &mut ticks, pos, propagule));
}

#[test]
#[ignore = "daily"]
fn a_sea_pickle_asks_only_its_own_may_place_on() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, pickle) = (state("minecraft:stone"), state("minecraft:sea_pickle"));
    let (mut level, mut ticks) = soils(f);
    level.set_raw(BlockPos::new(1, 1, 1), stone);
    level.answers.push((b.block(stone), false));
    assert!(b.can_survive(&mut level, &mut ticks, BlockPos::new(1, 2, 1), pickle));
    assert!(level.asked.borrow().is_empty());
}
