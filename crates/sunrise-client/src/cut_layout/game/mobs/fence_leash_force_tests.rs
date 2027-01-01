//! A NoAI pig leashed to a fence knot is pulled by the leash
//! (`Leashable.tickLeash` → `checkElasticInteractions`): its Motion and yaw at
//! ticks 1, 2 and 5 are vanilla 26.3's exact values
//! (tools/test_fence_leash_force_parity.py measured them on vanilla).
//!
//! The pig is summoned with a saved fence leash (`leash:[I;8,201,0]`), which
//! is only pending. The live holder is admitted from the real path at the
//! tick-1 boundary: the pending tag is restored into the live
//! `Holder::Knot([8,201,0])`, the hosted server gives that knot its entity
//! (`knot_ids`, as it tracks it to a guest), the fence is there, and the knot
//! the leash tick reads (`leash::knot_state`) is at (8.5, 201.375, 0.5).
use crate::game::load_resources;
use crate::settings::Settings;
use mod_api::EntityId;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    mobs::leash::{Holder, Pending, knot_state},
    motion::PlayerMotion,
    store::key::EntityKey,
};

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

const ELASTIC: &str = "00006099-0000-0000-0000-000000000001";
const SLACK: &str = "00006099-0000-0000-0000-000000000002";

/// A host with one placed guest (conn 2), so the server tracks the level and
/// gives its fence knots their entities.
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
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    for x in 0..3 {
        lp.common.lv
            .world
            .chunks
            .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(x, 0))
            .unwrap();
    }
    for x in 0..3 {
        lp.common.load_ticking_neighbourhood(x, 0);
    }
    lp.common.pl.player.set_live(PlayerMotion::new(
        game.motion,
        Vec3::new(24.5, 201.0, 12.5),
    ));
    let net = NetConfig {
        announce: false,
        ..NetConfig::lan(0, "fence-leash-test".into(), 2)
    };
    game.lan_host(
        lp, sunrise_gameplay::game::server_side::lan::LanSettings {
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
            name: "LeashGuest".into(),
        },
    ).unwrap();
    let mut guest = Guest::new(
        key,
        Joined {
            conn: 2,
            uuid: 2,
            name: "LeashGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [24.5, 201.0, 10.5],
        1,
    );
    guest.placed = true;
    guest.loaded = true;
    let server = &mut game.server;
    server.players.get_mut(key).unwrap().body_parts().seed([24.5, 201.0, 10.5]);
    server.lan.as_mut().unwrap().hub.guests.push(guest, &mut server.players);
    for command in [
        "forceload add 0 0 47 15",
        "fill 0 200 0 47 200 15 stone",
        "tick freeze",
        "setblock 8 201 0 oak_fence",
        "setblock 40 201 0 oak_fence",
        "summon pig 16.5 201 0.5 {NoAI:1b,PersistenceRequired:1b,Health:10f,Rotation:[0f,0f],Motion:[0d,0d,0d],leash:[I;8,201,0],UUID:[I;24729,0,0,1]}",
        "summon pig 43.5 201 0.5 {NoAI:1b,PersistenceRequired:1b,Health:10f,Rotation:[0f,0f],Motion:[0d,0d,0d],leash:[I;40,201,0],UUID:[I;24729,0,0,2]}",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }});
    game
}

fn pig(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> EntityKey {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(uuid).unwrap()) {
        Some(sunrise_gameplay_common::game::commands_common::Target::Mob(id)) => {
            entity_key(lp, id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let before = game.level_data.game_time;
    assert!(game.run_command(lp, "tick step 1"));
    game.tick_server(lp, false).unwrap();
    assert_eq!(game.level_data.game_time, before + 1, "one tick");
}

/// `(Motion, yaw)` as saved: the velocity and the yaw.
fn vectors(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> ([f64; 3], f32) {
    let key = pig(game, lp, uuid);
    let base = lp.common.lv.store.base(key).unwrap();
    let velocity = base.velocity;
    ([velocity.x, velocity.y, velocity.z], base.yaw)
}

#[test]
#[ignore = "daily"]
fn a_fence_leash_pulls_a_pig_as_vanilla_does() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {let (elastic, slack) = (pig(game, lp, ELASTIC), pig(game, lp, SLACK));
    // Before any tick: the saved leash is only pending; the pig is at rest
    // on stone, with gravity.
    for (key, fence) in [(elastic, [8, 201, 0]), (slack, [40, 201, 0])] {
        let m = lp.common.lv.bodies.mobs.get(key).unwrap();
        let base = lp.common.lv.store.base(key).unwrap();
        let velocity = base.velocity;
        assert_eq!(m.extra.leash_pending, Some(Pending::Knot(fence)), "pending");
        assert_eq!(m.extra.leash, None, "not live yet");
        let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
        assert!(synced.no_ai() && !synced.no_gravity());
        assert_eq!(
            ([velocity.x, velocity.y, velocity.z], base.yaw),
            ([0.0; 3], 0.0)
        );
    }
    assert!(game.run_command(lp, "execute if block 16 200 0 stone"));
    assert!(game.run_command(lp, "execute if block 43 200 0 stone"));
    step(game, lp);
    // The tick-1 boundary: the real restoration bound the live knot.
    for (uuid, fence) in [(ELASTIC, [8, 201, 0]), (SLACK, [40, 201, 0])] {
        let key = pig(game, lp, uuid);
        let leash = lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash;
        let pending = lp.common.lv.bodies.mobs.get(key).unwrap().extra.leash_pending;
        let knot = lp.common.lv.bodies.knots.iter().find(|(_, k)| k.fence == fence).map(|(key, _)| key);
        let state = knot_state(fence);
        eprintln!(
            "tick-1 binding {uuid}: leash={leash:?} pending={pending:?} knot entity={knot:?} at {:?}",
            state.position
        );
        assert_eq!(
            leash,
            Some(Holder::Knot(fence)),
            "the live holder is the fence's knot"
        );
        assert_eq!(pending, None, "restored");
        assert!(knot.is_some(), "the server gave that knot its entity");
        assert_eq!(
            [state.position.x, state.position.y, state.position.z],
            [
                f64::from(fence[0]) + 0.5,
                f64::from(fence[1]) + 0.375,
                f64::from(fence[2]) + 0.5
            ],
            "the knot the leash tick reads"
        );
        assert!(game.run_command(lp, &format!(
            "execute if block {} {} {} oak_fence",
            fence[0], fence[1], fence[2]
        )));
    }
    // The vanilla 26.3 values (two fresh runs, the same bytes).
    let expected: [(u32, [f64; 3], f32); 3] = [
        (
            1,
            [-0.48261553211124286, 0.0, -0.027147122962104232],
            9.049041,
        ),
        (2, [-0.895150152015108, 0.0, -0.05025677894260627], 25.98228),
        (
            5,
            [-1.707933110041183, 0.0, -0.07285963779554705],
            100.52993,
        ),
    ];
    let mut tick = 1;
    for (at, motion, yaw) in expected {
        while tick < at {
            step(game, lp);
            tick += 1;
        }
        assert_eq!(
            vectors(game, lp, SLACK),
            ([0.0; 3], 0.0),
            "slack at tick {at}"
        );
        assert_eq!(
            vectors(game, lp, ELASTIC),
            (motion, yaw),
            "elastic at tick {at}"
        );
    }})
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
