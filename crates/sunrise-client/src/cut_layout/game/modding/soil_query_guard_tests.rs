//! The soil's survival re-entry guard over the live level, on prepared resources.
use mod_api::{BlockPart, CanSustainPlantEvent, Hooks, LevelSide, Registrar};
use std::cell::Cell;
use std::sync::Arc;
use sunrise_core::position::{BlockPos, ChunkPos};
use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::native_hooks::enter_survival_query;
use sunrise_world::registry::BlockStateId;

const POS: BlockPos = BlockPos::new(5, 65, 5);

thread_local! {
    static ANSWER: Cell<Option<bool>> = const { Cell::new(None) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
    /// The world, plant position and plant state to probe the guard for, from inside the soil
    /// callback whose ground is two blocks below the plant.
    static PROBE: Cell<Option<(usize, BlockPos, BlockStateId)>> = const { Cell::new(None) };
    /// Whether a query for the plant itself and for the block under it could start there.
    static PROBED: Cell<Option<(bool, bool)>> = const { Cell::new(None) };
}

struct Soil;
#[mod_api::sunrise_part]
impl BlockPart for Soil {
    fn can_sustain_plant(
        &self,
        _: LevelSide<'_>,
        event: &mut CanSustainPlantEvent,
    ) -> Option<bool> {
        CALLS.set(CALLS.get() + 1);
        if let Some((world, plant, state)) = PROBE.get()
            && event.ground_pos == plant.offset(0, -2, 0)
        {
            let world = world as *const sunrise_level::world::World;
            let at_plant = enter_survival_query(world, plant, state);
            let plant_starts = at_plant.is_some();
            drop(at_plant);
            let under_plant = enter_survival_query(world, plant.offset(0, -1, 0), state);
            let under_starts = under_plant.is_some();
            drop(under_plant);
            PROBED.set(Some((plant_starts, under_starts)));
        }
        ANSWER.get()
    }
}

struct SoilMod;
#[mod_api::__subscriptions]
impl Hooks for SoilMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for id in ["minecraft:farmland", "minecraft:end_stone"] {
            let key = r.block_key(id);
            r.block_part(key, Soil);
        }
    }
}

fn with_game(
    name: &str,
    test: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
    ),
) {
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        &format!("cut_layout::game::soil_query_guard_tests::{name}"),
        "SUNRISE_SOIL_GUARD_CHILD",
        &["run"],
    ) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("soil_guard", Box::new(SoilMod))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        sunrise_gameplay::game::native_entity_refs::tests::with_game_at(
            root.prepared().to_path_buf(),
            |game| {
                game.options.dedicated = Some(Vec::new());
                game.with_turn(|game, lp| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    lp.common
                        .lv
                        .block_ticks
                        .add_empty_chunk(ChunkPos::new(0, 0))
                        .unwrap();
                    test(game, lp);
                });
            },
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_lit_crop_asks_its_soil_again_from_its_vegetation_rule_through_the_level_handle() {
    with_game(
        "a_lit_crop_asks_its_soil_again_from_its_vegetation_rule_through_the_level_handle",
        |game, lp| {
            use sunrise_level::chunk::Light;
            let registry = game.pack.assets.registry;
            lp.common
                .lv
                .world
                .set(
                    POS.x,
                    POS.y - 1,
                    POS.z,
                    registry.default_state("minecraft:farmland").unwrap(),
                )
                .unwrap();
            let section = ((POS.y - lp.common.lv.world.shape.min_y) >> 4) as usize;
            let chunk = Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap());
            Arc::make_mut(&mut chunk.sections[section]).light = Light::Uniform(0x08);
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let candidate = |name: &str| {
                registry
                    .default_state(name)
                    .unwrap()
                    .try_into_api()
                    .unwrap()
            };
            for (name, answer, survives) in [
                // The lit lower half's own rule asks and ignores the answer; its vegetation
                // rule asks again, and that refusal decides.
                ("minecraft:pitcher_crop", Some(false), false),
                ("minecraft:wheat", None, true),
            ] {
                ANSWER.set(answer);
                let before = CALLS.get();
                assert_eq!(
                    level.can_survive(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [POS.x, POS.y, POS.z],
                        candidate(name)
                    ),
                    Ok(survives),
                    "{name}"
                );
                assert_eq!(CALLS.get() - before, 2, "{name}: the soil is asked twice");
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_chorus_shape_update_guards_the_plant_not_the_block_above_its_soil_position() {
    with_game(
        "a_chorus_shape_update_guards_the_plant_not_the_block_above_its_soil_position",
        |game, lp| {
            let registry = game.pack.assets.registry;
            let plant = registry.default_state("minecraft:chorus_plant").unwrap();
            let end_stone = registry.default_state("minecraft:end_stone").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            lp.common
                .lv
                .world
                .set(POS.x, POS.y - 1, POS.z, air)
                .unwrap();
            lp.common.lv.world.set(POS.x, POS.y, POS.z, plant).unwrap();
            PROBE.set(Some((
                &lp.common.lv.world as *const sunrise_level::world::World as usize,
                POS,
                plant,
            )));
            // The end stone's shape update asks it about the chorus plant above it, at the
            // position below the end stone (`neighbourPos.below()`).
            game.level_set(lp, [POS.x, POS.y - 1, POS.z], end_stone)
                .unwrap();
            PROBE.set(None);
            assert_eq!(
                PROBED.get(),
                Some((false, true)),
                "the plant's own query is refused; the block under it is not"
            );
        },
    );
}
