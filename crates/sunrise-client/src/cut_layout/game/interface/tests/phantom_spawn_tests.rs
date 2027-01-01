//! `PhantomSpawner.tick` tests the player's position with `Level.canSeeSky`,
//! "sky light 15 here" (`BlockAndLightGetter.canSeeSky`), not a scan for a
//! full collision cube above. Glass and stained glass are full collision cubes
//! the sky light passes, so phantoms spawn under them; stone, water (which
//! damps the light) and a bottom slab (whose up face occludes the sky-light
//! column) do not. The world is lit by the vanilla light engine, not by hand.
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_level::chunk::Chunk;
use sunrise_level::light::{LightTables, apply_lighting, light_chunk};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        Options, PlayerMotion, Progress, Resources, Vec3, execution_role,
    },
};

/// The prepared resources, or `None` where CI has none (the test then skips).
fn resources() -> Option<std::path::PathBuf> {
    let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/sunrise-client")
                .join(sunrise_core::VANILLA_VERSION)
        });
    (root.join("occlusion.nbt").is_file() && root.join("entity-types.json").is_file())
        .then_some(root)
}

/// A server's game on `root`: hard difficulty, a long-inhabited chunk, the
/// player at (2.5, 99, 2.5), midnight (sky darken 11) and a fixed level seed.
fn game<'a>(
    root: &std::path::Path,
    resources: &'a mut Option<Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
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
        assert!(game.run_command(lp, "difficulty hard"));
        for x in -1..=0 {
            for z in -1..=0 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        // `getCurrentDifficultyAt`: an old chunk is harder, so every attempt
        // passes `isHarderThan(random * 3)` and the seed decides only the spawn.
        lp.common.lv.world.inhabited.insert((0, 0), 3_600_000);
        game.set_day_time(&lp.common.lv, 18000);
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(2.5, 99.0, 2.5)));
        lp.common.pl.stats.custom("time_since_rest", i32::MAX);
        lp.common.lv.world.random.get_mut().set_seed(0x5EED);
    });
    game
}

/// The sky light under a 5×5 roof of `roof` at y=100 (`None`: open sky), lit by
/// `tables`, and the phantoms 64 spawn attempts make for the player under it.
fn attempt(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    tables: &LightTables,
    roof: Option<&str>,
) -> (i32, Vec<Vec3>) {
    let mut chunk = Chunk::empty(0, 0);
    if let Some(roof) = roof {
        let state = game.pack.assets.registry.default_state(roof).unwrap().0;
        for x in 0..5 {
            for z in 0..5 {
                chunk.set(x, 100, z, state);
            }
        }
    }
    let region = [
        [None, None, None],
        [None, Some(&chunk), None],
        [None, None, None],
    ];
    let lights = light_chunk(&region, tables, true);
    apply_lighting(&mut chunk, lights);
    lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
    lp.common.lv.bodies.mobs = Default::default();
    let mut spawned = Vec::new();
    // `random.nextInt(timeSinceRest) >= 72000` almost always passes at
    // `i32::MAX`; 64 attempts leave no room for the draw to decide the test.
    for _ in 0..64 {
        lp.common.pl.stats.set_phantom_tick(0);
        game.spawn_phantoms(lp);
        spawned = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == sunrise_sim::mobs::Species::Phantom)
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().position())
            .collect();
        if !spawned.is_empty() {
            break;
        }
    }
    (i32::from(lp.common.lv.world.light(2, 99, 2) >> 4), spawned)
}

#[test]
#[ignore = "daily"]
fn phantoms_spawn_under_a_glass_roof() {
    let Some(root) = resources() else { return };
    let mut resources = None;
    let mut game = game(&root, &mut resources);
    game.with_turn(|game, lp| {
        let tables = LightTables::load(&root, game.pack.assets.registry, game.res.facts()).unwrap();

        // Open night sky.
        let (sky, phantoms) = attempt(game, lp, &tables, None);
        assert_eq!(sky, 15, "open sky light");
        assert!(!phantoms.is_empty(), "open sky spawns phantoms");

        // Full collision cubes the sky light still passes.
        for roof in ["minecraft:glass", "minecraft:red_stained_glass"] {
            let (sky, phantoms) = attempt(game, lp, &tables, Some(roof));
            assert_eq!(sky, 15, "{roof} passes the sky light down");
            assert!(!phantoms.is_empty(), "phantoms spawn under {roof}");
            // `playerPos.above(20 + nextInt(15)).east(-10 + nextInt(21))...`
            for at in phantoms {
                assert!(
                    (119.0..=133.0).contains(&at.y) && (at.x - 2.0).abs() <= 10.5,
                    "{at:?} is not in the spawn box above the player"
                );
            }
        }
    })
}

#[test]
#[ignore = "daily"]
fn no_phantoms_under_a_roof_the_sky_light_does_not_reach() {
    let Some(root) = resources() else { return };
    let mut resources = None;
    let mut game = game(&root, &mut resources);
    game.with_turn(|game, lp| {
        let tables = LightTables::load(&root, game.pack.assets.registry, game.res.facts()).unwrap();

        // Stone stops the light; water and ice damp it by a level; a bottom slab
        // is no full cube yet its up face occludes the sky-light column.
        for roof in [
            "minecraft:stone",
            "minecraft:water",
            "minecraft:ice",
            "minecraft:stone_slab",
        ] {
            let (sky, phantoms) = attempt(game, lp, &tables, Some(roof));
            assert!(sky < 15, "{roof} keeps the sky light out, got {sky}");
            assert!(phantoms.is_empty(), "no phantom under {roof}");
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
