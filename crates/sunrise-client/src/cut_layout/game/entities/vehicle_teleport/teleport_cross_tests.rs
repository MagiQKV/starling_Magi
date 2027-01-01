//! `/tp` of hanging entities (`BlockAttachedEntity.setPos`) and of any entity
//! kind into another dimension (`Entity.teleportCrossDimension`).
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Dim,
    sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::execution_role,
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
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = &*resources.insert(loaded.resources);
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
        game.native_lifecycle
            .begin_open(Some(mod_api::Authority::IntegratedServer));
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
    });
    game
}

/// `BlockAttachedEntity.setPos`: the block it hangs in is the floor of the
/// requested position; its bounds follow from it.
#[test]
#[ignore = "daily"]
fn tp_moves_a_frame_and_a_painting() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "summon minecraft:painting 0 2 0 {facing:0b}"));
        assert!(game.run_command(lp, "summon minecraft:item_frame 0 2 2 {Facing:3b}"));
        assert!(game.run_command(lp, "tp @e[type=minecraft:painting,limit=1] 3 2 0"));
        assert!(game.run_command(lp, "tp @e[type=minecraft:item_frame,limit=1] 3 2 2"));
        let bodies = &lp.common.lv.bodies;
        assert_eq!(bodies.paintings.iter().len(), 1);
        assert_eq!(bodies.paintings.iter().next().unwrap().1.pos, [3, 2, 0]);
        assert_eq!(bodies.item_frames.iter().len(), 1);
        assert_eq!(bodies.item_frames.iter().next().unwrap().1.pos, [3, 2, 2]);
    });
}

/// `Entity.teleportTo(ServerLevel, ..)` -> `teleportCrossDimension` for a
/// target in another level than the command source's.
#[test]
#[ignore = "daily"]
fn every_entity_kind_follows_a_cross_dimension_tp() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let back = (lp.common.lv.dim() != Dim::Nether
            && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok());
        assert_eq!(lp.common.lv.dim(), Dim::Nether);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let _ = lp
            .common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0));
        if let Some(back) = back {
            let _ = (lp.common.lv.dim() != back && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, back).is_ok());
        }
        for command in [
            "summon minecraft:armor_stand 0.5 2 0.5",
            "summon minecraft:item 1.5 2 0.5 {Item:{id:\"minecraft:stone\",count:1}}",
            "summon minecraft:item_frame 2.5 2 0.5 {Facing:3b}",
            "summon minecraft:arrow 3.5 2 0.5 {Motion:[0.0d,0.0d,0.0d]}",
            "summon minecraft:tnt 4.5 2 0.5",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
        for (ty, x) in [
            ("minecraft:armor_stand", 10.5),
            ("minecraft:item", 11.5),
            ("minecraft:item_frame", 12.5),
            ("minecraft:arrow", 13.5),
            ("minecraft:tnt", 14.5),
        ] {
            let command =
                format!("execute in minecraft:the_nether run tp @e[type={ty},limit=1] {x} 64 0.5");
            assert!(game.run_command(lp, &command), "{command}");
        }
        assert!(
            lp.common.lv.bodies.armor_stands.iter().len() == 0,
            "the stand left the overworld"
        );
        assert!(
            lp.common.lv.bodies.items.iter().len() == 0,
            "the item left the overworld"
        );
        assert!(
            lp.common.lv.bodies.item_frames.iter().len() == 0,
            "the frame left the overworld"
        );
        assert!(
            lp.common.lv.bodies.projectiles.iter().len() == 0,
            "the arrow left the overworld"
        );
        assert!(
            lp.common.lv.bodies.tnts.iter().len() == 0,
            "the tnt left the overworld"
        );
        let back = (lp.common.lv.dim() != Dim::Nether
            && !game.common.options.execution_role.is_client())
        .then_some(lp.common.lv.dim())
        .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok());
        assert_eq!(lp.common.lv.dim(), Dim::Nether);
        let position = |lp: &sunrise_gameplay::game::server_side::ServerTurn, key| {
            let at = lp.common.lv.store.base(key).unwrap().position();
            [at.x, at.y, at.z]
        };
        let bodies = &lp.common.lv.bodies;
        let (stand, _) = bodies.armor_stands.iter().next().expect("stand crossed");
        assert_eq!(position(lp, stand), [10.5, 64.0, 0.5]);
        let (item, _) = bodies.items.iter().next().expect("item crossed");
        assert_eq!(position(lp, item), [11.5, 64.0, 0.5]);
        let (_, frame) = bodies.item_frames.iter().next().expect("frame crossed");
        assert_eq!(frame.pos, [12, 64, 0]);
        let (arrow, _) = bodies.projectiles.iter().next().expect("arrow crossed");
        assert_eq!(position(lp, arrow), [13.5, 64.0, 0.5]);
        let (tnt_key, tnt) = bodies.tnts.iter().next().expect("tnt crossed");
        assert_eq!(position(lp, tnt_key), [14.5, 64.0, 0.5]);
        // `PrimedTnt.teleport`: the new entity has used a portal.
        assert!(tnt.used_portal, "the arrived tnt ignores its portal");
        if let Some(back) = back {
            let _ = (lp.common.lv.dim() != back && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, back).is_ok());
        }
    })
}

/// `Level.isInSpawnableBounds` on `BlockPos.containing`: the lower bounds are
/// inside, the upper bounds outside, so `/tp` accepts the world border
/// coordinates. Pins the bound (already true before the cross-dimension move).
#[test]
#[ignore = "daily"]
fn tp_accepts_the_spawnable_border_coordinates() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "summon minecraft:armor_stand 0.5 2 0.5"));
        for command in [
            "tp @e[type=minecraft:armor_stand,limit=1] -30000000 64 0",
            "tp @e[type=minecraft:armor_stand,limit=1] 0 -20000000 0",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
        for command in [
            "tp @e[type=minecraft:armor_stand,limit=1] -30000001 64 0",
            "tp @e[type=minecraft:armor_stand,limit=1] 0 -20000001 0",
            "tp @e[type=minecraft:armor_stand,limit=1] 30000000 64 0",
        ] {
            assert!(!game.run_command(lp, command), "{command}");
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
