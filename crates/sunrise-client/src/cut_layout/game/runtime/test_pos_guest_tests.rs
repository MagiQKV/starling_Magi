//! `TestCommand.showPos` under `execute as <guest>`: the source player is
//! the guest, and its own `pick` (eyes and view) finds the block, while the
//! message goes to the command's issuer
//! (tools/test_test_pos_guest_parity.py measures the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::{Options, Progress, Resources};
#[cfg(test)]
use sunrise_gameplay_common::game::{commands_common, execution_role};
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
};

pub(crate) const GUEST: &str = "H274Guest";

/// A host on a stone floor with one connected, placed guest (conn 2).
pub(crate) fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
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
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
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
        for x in 0..2 {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        assert!(game.run_command(lp, "fill 0 99 0 31 99 15 stone"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 6.5)));
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "h274-test".into(), 2)
        };
        game.lan_host(
            lp,
            sunrise_gameplay::game::server_side::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            net,
            HubConfig {
                default_game_mode: 1,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 2,
                entity_id: 2,
                fake: false,
                name: GUEST.into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 2,
                uuid: 2,
                name: GUEST.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [22.5, 101.0, 9.5],
            1,
        );
        guest.placed = true;
        guest.loaded = true;
        // Its view, as the client sent it: straight down.
        let mut parts = game.server.players.get_mut(key).unwrap().body_parts();
        parts.seed([22.5, 101.0, 9.5]);
        *parts.pitch = 90.0;
        let server = &mut game.server;
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut server.players);
    });
    game
}

/// Runs `command`: whether it succeeded and what the issuer was told.
fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Vec<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect(),
    )
}

#[test]
#[ignore = "daily"]
fn test_pos_as_a_guest_uses_the_guest_s_view() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    // One test box, under the guest (TestCommand.createTestPositionAround:
    // around the host, who stands there for it).
    game.with_turn(|game, lp| {
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(16.5, 100.0, 0.5);
        assert!(run(game, lp, "test create minecraft:always_pass 10 10 10").0);
        // The host stands away from it, looking straight down.
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(4.5, 101.0, 6.5);
        (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 90.0);
        let host = run(game, lp, "test pos");
        assert!(!host.0, "the host's own view finds no test: {host:?}");
        // As the guest: the guest's view finds its box, and the issuer is told.
        assert_eq!(
            run(game, lp, &format!("execute as {GUEST} run test pos")),
            (
                true,
                vec!["Position relative to minecraft:always_pass: 6, 0, 5".to_owned()]
            )
        );
        // The host's place and view are its own again.
        let p = lp.common.pl.player.as_ref().unwrap().position;
        assert_eq!(
            ([p.x, p.y, p.z], lp.common.pl.yaw, lp.common.pl.pitch),
            ([4.5, 101.0, 6.5], 0.0, 90.0)
        );
        let host = game.server.lan.as_ref().unwrap();
        let g = game.server.players.by_conn(host, 2).unwrap().body_view();
        assert_eq!((g.body.position(), g.pitch), ([22.5, 101.0, 9.5], 90.0));
        // At the guest, as the host: still the host's view.
        // (execute reports no failure of its own: the issuer is just told nothing.)
        assert_eq!(
            run(game, lp, &format!("execute at {GUEST} run test pos")).1,
            Vec::<String>::new()
        );
    });
}

/// Added controls (after the baseline): a source with no entity, a missing
/// connected player and a guest whose view finds no test are refused as
/// before, and every place and view is back afterwards.
#[test]
#[ignore = "daily"]
fn test_pos_refuses_other_sources_and_restores_the_views() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(16.5, 100.0, 0.5);
        assert!(run(game, lp, "test create minecraft:always_pass 10 10 10").0);
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(4.5, 101.0, 6.5);
        (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 90.0);
        let key = |r: commands_common::R<i32>| format!("{:?}", r.unwrap_err());
        let requires = "permissions.requires.player";
        // An explicit source with no entity (the server's).
        let server = game.server_source(lp);
        assert!(key(game.execute_line(lp, "test pos", server)).contains(requires));
        // A connected player that is not there.
        let mut missing = game.player_source(lp);
        missing.entity = Some(commands_common::Target::Guest(99));
        assert!(key(game.execute_line(lp, "test pos", missing)).contains(requires));
        // The guest looking up: its own view finds no test.
        let host = game.server.lan.as_ref().unwrap();
        *game
            .server
            .players
            .by_conn_mut(host, 2)
            .unwrap()
            .body_parts()
            .pitch = -90.0;
        let mut guest = game.player_source(lp);
        guest.entity = Some(commands_common::Target::Guest(2));
        assert!(
            key(game.execute_line(lp, "test pos", guest))
                .contains("commands.test.error.no_test_containing_pos")
        );
        let p = lp.common.pl.player.as_ref().unwrap().position;
        assert_eq!(
            ([p.x, p.y, p.z], lp.common.pl.yaw, lp.common.pl.pitch),
            ([4.5, 101.0, 6.5], 0.0, 90.0)
        );
        let host = game.server.lan.as_ref().unwrap();
        let g = game.server.players.by_conn(host, 2).unwrap().body_view();
        assert_eq!((g.body.position(), g.pitch), ([22.5, 101.0, 9.5], -90.0));
        assert_eq!(lp.common.lv.dim(), Dim::Overworld);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
