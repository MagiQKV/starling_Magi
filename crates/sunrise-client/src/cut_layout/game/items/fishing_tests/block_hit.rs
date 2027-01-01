//! A flying bobber that strikes a block calls its `onProjectileHit`
//! (`FishingHook.onHitBlock` -> `Projectile.onHitBlock`, #12936): a target
//! block is powered and a bell rings, both credited to the rod's owner.
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
use sunrise_gameplay_common::game::fishing_common::{Hook, bounds};
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        Arc, Instant, ItemStack, Options, PathBuf, PlayerMotion, Progress, Vec3,
    },
};

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = PathBuf::from(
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
        Instant::now(),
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
        for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
            assert!(game.run_command(lp, command), "{command}");
        }
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 8.5)));
        lp.common.pl.selected = 0;
        game.set_mode_id(lp, 0);
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:fishing_rod", 1));
    });
    game
}

/// A bobber at `from` flying east at 0.5 a tick, ticked until the custom
/// statistic `stat` counts its first hit (or 20 ticks).
fn cast_east(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    from: Vec3,
    stat: &str,
) {
    let mut base = EntityBase::new(
        mod_api::EntityId::new(7).unwrap(),
        mod_api::__private::entity_types::FISHING_BOBBER,
        [0, 0, 0, 7],
        from,
        DEFAULT_MAX_AIR,
    );
    base.velocity = Vec3::new(0.5, 0.0, 0.0);
    admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds(from),
        FamilyBody::for_kind(base.kind),
        &[],
        true,
        |bodies, key| {
            bodies.hooks.insert(key, Hook::remote(from));
        },
    )
    .expect("test hook admitted");
    for _ in 0..20 {
        game.tick_entities_walk(lp, true).unwrap();
        if lp.common.pl.stats.get("custom", stat) > 0 {
            break;
        }
    }
}

fn property(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    at: [i32; 3],
    key: &str,
) -> Option<String> {
    let state = lp.common.lv.world.block(at[0], at[1], at[2]);
    game.pack
        .assets
        .registry
        .state(state)
        .and_then(|s| s.properties.get(key).cloned())
}

#[test]
#[ignore = "daily"]
fn a_bobber_powers_a_target_block_and_counts_the_hit() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "setblock 4 64 2 minecraft:target"));
        // Nothing under its flight: the target is the first block it meets.
        assert!(game.run_command(lp, "fill 0 63 0 3 63 4 minecraft:air"));
        assert_eq!(
            property(game, lp, [4, 64, 2], "power").as_deref(),
            Some("0")
        );
        // checkCollision's ray (the bobber's centre) comes before move(): from 2.7 its
        // third tick's ray, 3.66 to 4.08, crosses the face before the box can stop
        // it at 3.875.
        cast_east(game, lp, Vec3::new(2.7, 64.6, 2.5), "minecraft:target_hit");
        let power: u32 = property(game, lp, [4, 64, 2], "power")
            .and_then(|p| p.parse().ok())
            .expect("a power");
        assert!(power > 0, "the target stayed unpowered");
        assert_eq!(lp.common.pl.stats.get("custom", "minecraft:target_hit"), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_bobber_rings_a_floor_bell_on_its_side() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "setblock 4 64 5 minecraft:bell[attachment=floor,facing=east]"
        ));
        // Struck on the west face (the bell's axis), low enough for isProperHit.
        cast_east(game, lp, Vec3::new(2.5, 64.6, 5.5), "minecraft:bell_ring");
        assert_eq!(lp.common.pl.stats.get("custom", "minecraft:bell_ring"), 1);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
