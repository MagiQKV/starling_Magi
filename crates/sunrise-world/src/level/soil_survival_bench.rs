//! Survival timing with no soil Part, over a level that asks the installed Parts as the game does.
use super::tests::{TestLevel, fixture};
use super::*;

/// A test level whose soil presence check and soil question run the game's own Part lookup.
struct GameLikeLevel {
    inner: TestLevel,
}
impl BlockEntityNeighbors for GameLikeLevel {}
impl LevelAccess for GameLikeLevel {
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
        _: SoilQuery,
        _: &mut Option<bool>,
    ) -> bool {
        // The game's dispatch returns here when no soil Part listens.
        let _ = mod_api::__private::has_part_hook(mod_api::HookId::CanSustainPlant);
        false
    }
    fn asks_can_sustain_plant(&self) -> bool {
        mod_api::__private::has_part_hook(mod_api::HookId::CanSustainPlant)
    }
}

/// With no soil Part over the game's own Part lookup, crops and a vegetation plant keep vanilla's
/// answers. Prints the median nanoseconds per `can_survive` call: `SOIL_BENCH_CALLS` raises the
/// call count for a timing run (`--release --ignored --exact --nocapture` on an idle machine).
#[test]
#[ignore = "daily"]
fn crops_without_a_soil_part_keep_vanilla_survival_and_report_their_time() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let mut level = GameLikeLevel {
        inner: TestLevel::new(b),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let pos = BlockPos::new(1, 2, 1);
    let ground = BlockPos::new(1, 1, 1);
    // Label, plant, ground, sky light (None is full light), and vanilla's answer.
    let cases = [
        (
            "wheat_lit",
            "minecraft:wheat",
            "minecraft:farmland",
            None,
            true,
        ),
        (
            "wheat_dark",
            "minecraft:wheat",
            "minecraft:farmland",
            Some(0),
            false,
        ),
        (
            "pitcher_lit",
            "minecraft:pitcher_crop",
            "minecraft:farmland",
            None,
            true,
        ),
        (
            "pitcher_dark",
            "minecraft:pitcher_crop",
            "minecraft:farmland",
            Some(0),
            false,
        ),
        (
            "dandelion",
            "minecraft:dandelion",
            "minecraft:grass_block",
            None,
            true,
        ),
    ];
    let calls: u32 = std::env::var("SOIL_BENCH_CALLS")
        .ok()
        .and_then(|calls| calls.parse().ok())
        .unwrap_or(20_000);
    for (label, plant, soil, sky, survives) in cases {
        let plant = state(plant);
        level.set_raw(ground, state(soil));
        level.inner.sky_light = sky;
        let mut runs = Vec::with_capacity(5);
        let mut alive = 0u32;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            for _ in 0..calls {
                alive += std::hint::black_box(b.can_survive(
                    &mut level,
                    &mut ticks,
                    std::hint::black_box(pos),
                    plant,
                )) as u32;
            }
            runs.push(start.elapsed().as_nanos() as f64 / f64::from(calls));
        }
        assert_eq!(alive, if survives { 5 * calls } else { 0 }, "{label}");
        runs.sort_by(f64::total_cmp);
        println!(
            "SOIL_BENCH case={label} median_ns={:.2} min_ns={:.2} alive={alive}",
            runs[2], runs[0]
        );
    }
}
