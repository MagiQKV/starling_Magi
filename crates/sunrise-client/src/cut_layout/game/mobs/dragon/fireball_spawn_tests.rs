use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;
use {
    sunrise_gameplay::game::ServerGame, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
};

fn end_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> ServerGame<'a> {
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
        // The End as its own level (`execute in minecraft:the_end`), with a
        // forced chunk so the server ticks it.
        assert_eq!(
            (lp.common.lv.dim() != crate::game::Dim::End
                && !game.common.options.execution_role.is_client())
            .then_some(lp.common.lv.dim())
            .filter(|_| game.set_root_dim(lp, crate::game::Dim::End).is_ok()),
            Some(crate::game::Dim::Overworld)
        );
        assert!(game.dimension_type(lp).has_ender_dragon_fight, "the End");
        let layout = lp.common.lv.world.layout();
        for x in -1..2 {
            for z in -1..2 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::with_layout(x, z, layout)));
            }
        }
        // Direct insertion bypasses the streamer's light queue. /forceload waits
        // for the center column to be lit; the surrounding eight are already resident.
        lp.common.lv.world.dirty_light.insert((0, 0));
        assert!(game.run_command(lp, "forceload add 0 0"));
    });
    game
}

/// The level's dragon fireballs: its projectiles of that kind, with their keys.
fn dragon_fireballs<'a>(
    _game: &ServerGame<'_>,
    lp: &'a sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<(
    sunrise_sim::store::key::EntityKey,
    &'a sunrise_sim::projectiles::Projectile,
)> {
    lp.common
        .lv
        .bodies
        .projectiles
        .iter()
        .filter(|(_, p)| p.kind == sunrise_sim::projectiles::ProjectileKind::DragonFireball)
        .collect()
}

/// The stored position and velocity of the fireball `key`.
fn fireball_motion(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    key: sunrise_sim::store::key::EntityKey,
) -> (Vec3, Vec3) {
    let base = lp.common.lv.store.base(key).expect("fireball base");
    (base.position(), base.velocity)
}

/// `(v + normalize(v) × 0.1) × 0.95F`: AbstractHurtingProjectile.tick's new motion.
fn hurting_motion(v: Vec3) -> Vec3 {
    let l = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    let inertia = f64::from(0.95_f32);
    Vec3::new(
        (v.x + v.x / l * 0.1) * inertia,
        (v.y + v.y / l * 0.1) * inertia,
        (v.z + v.z / l * 0.1) * inertia,
    )
}

#[test]
#[ignore = "daily"]
fn the_dragons_fireball_starts_at_its_start_with_a_tenth_of_its_direction() {
    let mut resources = None;
    let mut game = end_game(&mut resources);
    let start = Vec3::new(0.5, 100.0, 0.5);
    game.with_turn(|game, lp| {
        game.spawn_dragon_fireball(lp, start, Vec3::new(3.0, 0.0, 4.0));
        let (key, _) = dragon_fireballs(game, lp)
            .last()
            .copied()
            .expect("one fireball");
        let (position, velocity) = fireball_motion(lp, key);
        assert_eq!(position, start);
        // `Vec3.normalize().scale(0.1)` in doubles: 4 / 5 × 0.1 is 0.08000000000000002.
        assert_eq!(velocity, Vec3::new(3.0 / 5.0 * 0.1, 0.0, 4.0 / 5.0 * 0.1));
    });
}

/// The old engine's first End world tick (recorded, then compared with
/// `AbstractHurtingProjectile.tick`'s).
#[test]
#[ignore = "daily"]
fn the_dragons_fireball_first_world_tick() {
    let mut resources = None;
    let mut game = end_game(&mut resources);
    game.with_turn(|game, lp| {assert!(game.run_command(lp, "tick freeze"));
    let start = Vec3::new(0.5, 100.0, 0.5);
    game.spawn_dragon_fireball(lp, start, Vec3::new(3.0, 0.0, 4.0));
    assert!(game.run_command(lp, "tick step 1"));
    game.tick_server(lp, false).unwrap();
    // Back in the End level to read its own list.
    let _ = (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::End
        && !game.common.options.execution_role.is_client())
    .then_some(lp.common.lv.dim())
    .filter(|_| game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::End).is_ok());
    let after: Vec<(Vec3, Vec3)> = dragon_fireballs(game, lp)
        .into_iter()
        .map(|(key, _)| fireball_motion(lp, key))
        .collect();
    eprintln!(
        "H127 after one End tick: fireballs {}, breath clouds {}, dim end {}",
        dragon_fireballs(game, lp).len(),
        lp.common.lv.bodies.clouds.iter().len(),
        game.dimension_type(lp).has_ender_dragon_fight
    );
    let v = Vec3::new(0.06, 0.0, 0.08);
    let motion = hurting_motion(v);
    let expected = (
        Vec3::new(start.x + motion.x, start.y + motion.y, start.z + motion.z),
        motion,
    );
    eprintln!(
        "H127 dragon fireball one tick: actual {after:?}, AbstractHurtingProjectile {expected:?}"
    );
    assert_eq!(
        after,
        vec![expected],
        "AbstractHurtingProjectile's first tick"
    );});
}

/// The pinned chain normalizes twice (`DragonStrafePlayerPhase` then
/// `assignDirectionalMovement`): for (1, 0, -1) one normalization gives
/// 0.07071067811865475 and two give 0.07071067811865477.
#[test]
#[ignore = "daily"]
fn the_dragons_fireball_direction_is_normalized_twice() {
    let mut resources = None;
    let mut game = end_game(&mut resources);
    game.with_turn(|game, lp| {
        game.spawn_dragon_fireball(lp, Vec3::new(0.5, 100.0, 0.5), Vec3::new(1.0, 0.0, -1.0));
        let (key, _) = dragon_fireballs(game, lp)
            .last()
            .copied()
            .expect("one fireball");
        let (_, velocity) = fireball_motion(lp, key);
        assert_eq!(
            velocity,
            Vec3::new(0.07071067811865477, 0.0, -0.07071067811865477)
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
