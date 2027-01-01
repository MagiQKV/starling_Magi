//! A new mob's yaw as its vanilla spawn path sets it (#12973): `/summon`
//! without NBT loads the mob from `{id:..}` and keeps yaw 0 with no
//! level-random draw (`SummonCommand.createEntity`), and `EntityType.create`
//! (spawn eggs, a dispenser's eggs, mob buckets) wraps its draw with
//! `Mth.wrapDegrees`.
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::creatures::SpawnReason;
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::key::EntityKey;
use {
    crate::game::*,
    sunrise_gameplay_common::game::{Options, Progress},
};

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        for command in [
            "forceload add 0 0",
            "fill 0 99 0 15 99 15 stone",
            "tick freeze",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    game
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn yaw_of(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> f32 {
    let key = entity_key(lp, id).expect("spawned");
    lp.common.lv.store.base(key).expect("spawned").yaw
}

#[test]
#[ignore = "daily"]
fn a_summoned_mob_without_nbt_faces_south() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let before: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect();
        assert!(game.run_command(lp, "summon pig 4.5 100 8.5"));
        let pig = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(key, _)| !before.contains(key))
            .map(|(key, _)| key)
            .expect("summoned");
        assert_eq!(lp.common.lv.store.base(pig).unwrap().yaw, 0.0);
    });
}

#[test]
#[ignore = "daily"]
fn a_spawn_eggs_yaw_is_the_wrapped_level_draw() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // Draws until one lands in [180, 360), where wrapping changes the value.
    let mut checked = false;
    game.with_turn(|game, lp| {
        for _ in 0..32 {
            let mut level = lp.common.lv.world.random.get().clone();
            let draw = level.next_float() * 360.0;
            let id = game
                .spawn_mob_spawned(
                    lp,
                    "pig",
                    [4.5, 100.0, 8.5],
                    SpawnSite::Finalizing(SpawnReason::SpawnItemUse),
                )
                .expect("pig");
            let yaw = yaw_of(game, lp, id);
            assert_eq!(yaw, sunrise_level::camera_math::wrap_degrees(draw));
            assert!((-180.0..180.0).contains(&yaw), "{yaw}");
            if draw >= 180.0 {
                checked = true;
                break;
            }
        }
        assert!(checked, "no draw of 180 or more in 32 spawns");
    });
}

#[test]
#[ignore = "daily"]
fn a_dispensed_mob_takes_the_wrapped_draw_too() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let mut level = lp.common.lv.world.random.get().clone();
        let draw = level.next_float() * 360.0;
        let id = game
            .spawn_mob_at(lp, "pig", (4, 100, 8), false)
            .expect("pig");
        assert_eq!(
            yaw_of(game, lp, id),
            sunrise_level::camera_math::wrap_degrees(draw)
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
