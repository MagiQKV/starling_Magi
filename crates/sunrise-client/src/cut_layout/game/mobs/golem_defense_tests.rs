//! An iron golem defends a villager from the player it selects:
//! `DefendVillageTargetGoal.canUse` asks the villagers in its box for the
//! reputation of each player in that box (`Villager.getPlayerReputation`,
//! the gossips about that player's UUID), and a player at -100 or below
//! becomes the target (tools/test_golem_defense_guest_parity.py measures the
//! same on vanilla 26.3 with two real players).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
};

const GUEST: &str = "GolemGuest";

/// A host on a stone floor with one connected, placed guest (conn 2).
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
        for x in 0..2 {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        for x in 0..2 {
            lp.common.load_ticking_neighbourhood(x, 0);
        }
        assert!(game.run_command(lp, "fill 0 99 0 31 99 15 stone"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(28.5, 100.0, 10.5)));
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "golem-defense-test".into(), 2)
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
        // Reserve the manually installed guest in the shared runtime ID allocator.
        game.server.next_entity = game.server.next_entity.max(2);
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
            [12.5, 100.0, 10.5],
            1,
        );
        guest.placed = true;
        guest.loaded = true;
        // Its view, as the client sent it: straight down.
        let server = &mut game.server;
        let mut body = server.players.get_mut(key).unwrap().body_parts();
        body.seed([12.5, 100.0, 10.5]);
        *body.pitch = 90.0;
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

const VILLAGER: &str = "00000901-0000-0000-0000-000000000002";

/// The golem, and a villager whose gossips put the guest (UUID 2) at `value`
/// times -5; the host player stands out of the golem's box.
fn scene(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    value: i32,
) {
    for command in [
        "summon iron_golem 10.5 100 10.5 {PersistenceRequired:1b,PlayerCreated:0b,UUID:[I;2305,0,0,1]}"
            .to_owned(),
        format!(
            "summon villager 14.5 100 12.5 {{NoAI:1b,PersistenceRequired:1b,UUID:[I;2305,0,0,2],\
             Gossips:[{{Type:\"major_negative\",Value:{value},Target:[I;0,0,0,2]}}]}}"
        ),
        format!("gamemode survival {GUEST}"),
        "tick freeze".to_owned(),
    ] {
        let (ok, said) = run(game, lp, &command);
        assert!(ok, "{command}: {said:?}");
    }
    let (_, gossips) = run(game, lp, &format!("data get entity {VILLAGER} Gossips"));
    assert!(gossips.concat().contains("[I; 0, 0, 0, 2]"), "{gossips:?}");
}

/// The guest on LAN that mob `id` is bound to, from its selected incarnation.
fn selected_conn(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<u32> {
    let key = entity_key_of(&lp.common.lv.store, id)?;
    let hub = &game.server.lan.as_ref()?.hub;
    let incarnation = lp.common.lv.bodies.living(key)?.selected?;
    hub.guests
        .by_incarnation(incarnation)
        .map(|guest| guest.conn)
}

/// Whether the golem targets the guest after `ticks` server ticks.
fn targets_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: usize,
) -> bool {
    for _ in 0..ticks {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
    let (key, golem) = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::IronGolem)
        .expect("the golem");
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    golem.ai.target == Some(sunrise_sim::mobs::Who::Player)
        && selected_conn(game, lp, id) == Some(2)
}

#[test]
#[ignore = "daily"]
fn a_golem_targets_the_guest_its_villager_hates() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        scene(game, lp, 20);
        assert!(
            targets_guest(game, lp, 40),
            "a reputation of -100 makes the selected guest the target"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_golem_leaves_a_guest_at_minus_95_alone() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        scene(game, lp, 19);
        assert!(!targets_guest(game, lp, 40), "-95 is above the threshold");
    });
}

#[test]
#[ignore = "daily"]
fn control_with_the_guest_as_the_level_player_the_golem_targets_it() {
    // The same scene, the mobs' reputation snapshot keyed by the guest: the
    // goal itself works, only the identity it reads differs.
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        game.level.player_uuid = Some([0, 0, 0, 2]);
        scene(game, lp, 20);
        assert!(targets_guest(game, lp, 40));
    });
}

// Added after the baseline: the converse identities. The level's player (the
// host, UUID 1) is hated and the selected guest is not: no defence. Then the
// host is the nearest player: its own gossip makes it the target.
#[test]
#[ignore = "daily"]
fn control_a_hated_host_does_not_turn_the_golem_on_the_selected_guest() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {game.level.player_uuid = Some([0, 0, 0, 1]);
    for command in [
        "summon iron_golem 10.5 100 10.5 {PersistenceRequired:1b,PlayerCreated:0b,UUID:[I;2305,0,0,1]}"
            .to_owned(),
        "summon villager 14.5 100 12.5 {NoAI:1b,PersistenceRequired:1b,UUID:[I;2305,0,0,2],\
         Gossips:[{Type:\"major_negative\",Value:20,Target:[I;0,0,0,1]},\
         {Type:\"minor_positive\",Value:1,Target:[I;0,0,0,2]}]}"
            .to_owned(),
        format!("gamemode survival {GUEST}"),
        "tick freeze".to_owned(),
    ] {
        let (ok, said) = run(game, lp, &command);
        assert!(ok, "{command}: {said:?}");
    }
    assert!(
        !targets_guest(game, lp, 40),
        "the selected guest is not hated"
    );
    // The guest leaves; the host, hated, is the player the golem now sees.
    assert!(game.run_command(lp, &format!("tp {GUEST} 28.5 100 3.5")));
    if let Some(p) = lp.common.pl.player.as_mut() {
        p.position = Vec3::new(12.5, 100.0, 10.5);
    }
    // Judged on the tick the golem takes its target: left to run on, the
    // golem hits the survival host, and two strong rolls kill it, after which
    // the target goes (`TargetGoal.canContinueToUse`) and what follows depends
    // on those rolls, not on whom it chose.
    let golem_of = |_game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
        let (key, m) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::IronGolem)
            .unwrap();
        (lp.common.lv.store.base(key).unwrap().id.get(), m.ai.target)
    };
    for _ in 0..40 {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
        if golem_of(game, lp).1.is_some() {
            break;
        }
    }
    let (golem_id, target) = golem_of(game, lp);
    assert_eq!(target, Some(sunrise_sim::mobs::Who::Player));
    assert_ne!(
        selected_conn(game, lp, golem_id),
        Some(2),
        "the target is the host, not the guest"
    );});
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
