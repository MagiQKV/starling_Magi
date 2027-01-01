//! Witness for `Pig.mobInteract` and `Strider.mobInteract`: the real guest
//! Interact route, with only the world and connection constructed by the test.
use serde_json::json;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::{
    buf::Reader,
    packets::{
        configuration::ClientInformation,
        play::{Interact, PlayerInput, Serverbound},
    },
};
use sunrise_sim::{
    lan::{
        Joined, NetConfig, PlayerSender,
        guest::{Guest, InboxItem},
        hub::HubConfig,
    },
    mobs::Mob,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    },
};
use {
    mod_api::EntityId, sunrise_gameplay::game::lan::LanSettings,
    sunrise_gameplay::game::native_entity_refs::tests,
    sunrise_gameplay_common::game::execution_role::ExecutionRole,
};

const TEST: &str = "cut_layout::game::server_side::mounts::steerable_boarding_tests::interact_with_a_pig_or_strider";
const CHILD: &str = "SUNRISE_STEERABLE_BOARDING_CHILD";
const VEHICLE: u32 = 42;
const MOB_RIDER: u32 = 43;
const PLAYER: u32 = 44;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Passenger {
    Empty,
    Mob,
    Guest,
}

fn scene(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    passenger: Passenger,
    saddled: bool,
    held: Option<&str>,
    secondary: bool,
) -> serde_json::Value {
    let at = Vec3::new(0.5, 100.0, 2.5);
    let (player_id, other_id) = (game.server.next_entity, game.server.next_entity + 1);
    game.server.next_entity = other_id + 1;
    let (conn, other_conn) = (player_id, other_id);
    let mob_type = |id| game.res.mob_types().get(id).unwrap().clone();
    let mut vehicle = Mob::new(mob_type(kind), 0.0);
    vehicle.set_saddle(saddled.then(|| ItemStack::new("minecraft:saddle", 1)));
    let mob_rider =
        (passenger == Passenger::Mob).then(|| Mob::new(mob_type("minecraft:chicken"), 0.0));
    let stale: Vec<_> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in stale {
        game.complete_mob_removal_for_test(lp, key, false);
    }
    let vehicle_base = EntityBase::new(
        EntityId::new(VEHICLE).unwrap(),
        vehicle.kind.type_key,
        [0, 0, 0, VEHICLE as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, vehicle_base, ColdBase::new(), vehicle);
    if let Some(rider) = mob_rider {
        let rider_base = EntityBase::new(
            EntityId::new(MOB_RIDER).unwrap(),
            rider.kind.type_key,
            [0, 0, 0, MOB_RIDER as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, rider_base, ColdBase::new(), rider);
        assert!(game.start_riding_target(lp, Target::Mob(MOB_RIDER), Target::Mob(VEHICLE), true));
    }

    let (sender, _packets) = mpsc::channel();
    let make_guest = |conn, id: u32, name: &str, position| {
        let mut guest = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            Joined {
                conn,
                uuid: u128::from(conn),
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "fixture".into(),
                sender: PlayerSender::new(sender.clone(), Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            id as i32,
            position,
            2,
        );
        guest.dimension = lp.common.lv.dim().id().to_owned();
        guest.placed = true;
        guest.loaded = true;
        guest.load_timeout = 0;
        guest
    };
    let mut guest = make_guest(conn, player_id, "BoardingPlayer", [0.5, 100.0, 0.5]);
    let guest_rider = (passenger == Passenger::Guest)
        .then(|| make_guest(other_conn, other_id, "SeatedPlayer", [at.x, at.y, at.z]));
    // PlayerInput and Interact agree about secondary use. Interact's handling
    // of stale PlayerInput is a different packet-parity problem.
    for packet in [
        Serverbound::PlayerInput(PlayerInput {
            flags: if secondary { 32 } else { 0 },
        }),
        Serverbound::Interact(Interact {
            id: VEHICLE as i32,
            hand: 0,
            location: [0.0, 0.45, 0.0],
            secondary,
        }),
    ] {
        let encoded = packet.encode();
        let mut reader = Reader::new(&encoded);
        let id = reader.varint().unwrap();
        guest.inbox.push_back(InboxItem::Packet(
            Serverbound::decode(id, reader.rest()).unwrap(),
            None,
        ));
    }
    let mut guest_rider = guest_rider;
    let server = &mut game.server;
    guest.player = sunrise_sim::lan::PlayerSlab::allocate(
        &mut server.players,
        sunrise_sim::lan::ActorIdentity {
            conn: guest.conn,
            uuid: guest.uuid,
            entity_id: guest.entity_id,
            fake: guest.is_fake(),
            name: guest.name.as_str().into(),
        },
    )
    .unwrap();
    {
        let record = server.players.get_mut(guest.player).unwrap();
        record.body_parts().seed([0.5, 100.0, 0.5]);
        let common = &mut record.common;
        common.inventory[common.selected] = held.map(|item| ItemStack::new(item, 1));
    }
    if let Some(rider) = guest_rider.as_mut() {
        rider.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: rider.conn,
                uuid: rider.uuid,
                entity_id: rider.entity_id,
                fake: rider.is_fake(),
                name: rider.name.as_str().into(),
            },
        )
        .unwrap();
        let mut body = server.players.get_mut(rider.player).unwrap().body_parts();
        body.seed([at.x, at.y, at.z]);
    }
    let rider_conn = guest_rider.as_ref().map(|rider| rider.conn);
    let guests = &mut server.lan.as_mut().unwrap().hub.guests;
    guests.remove_where(&mut server.players, |_| false);
    guests.push(guest, &mut server.players);
    if let Some(rider) = guest_rider {
        guests.push(rider, &mut server.players);
    }
    if let Some(conn) = rider_conn {
        assert!(game.start_riding_target(lp, Target::Guest(conn), Target::Mob(VEHICLE), true));
    }
    assert_eq!(
        game.has_seated_passengers(lp, VEHICLE),
        passenger != Passenger::Empty,
        "fixture seat"
    );
    game.server.level_pass = Default::default();
    game.tick_lan_ingress(lp);

    let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
    let mut seats = game
        .seated_passengers(lp, VEHICLE)
        .into_iter()
        .map(|(_, id, player)| match (id, player) {
            (MOB_RIDER, false) => "mob",
            (id, true) if id == player_id => "player",
            (id, true) if id == other_id => "other_player",
            _ => panic!("unexpected passenger {id}"),
        })
        .collect::<Vec<_>>();
    seats.sort_unstable();
    let riding = game.side_guest_vehicle(&*lp, guest.conn) == Some(VEHICLE);
    let record = game.server.players.get(guest.player).unwrap();
    let held = record.common.inventory[record.common.selected]
        .as_ref()
        .map_or(0, |stack| stack.count);
    json!({"seats": seats, "riding": riding,
           "held": held,
           "saddled": game.mob_object(lp, VEHICLE).unwrap().saddle_item().is_some()})
}

#[test]
#[ignore = "daily"]
fn interact_with_a_pig_or_strider() {
    run_interact_with_a_pig_or_strider();
}

pub(crate) fn run_interact_with_a_pig_or_strider() {
    if tests::run_fresh_cases(TEST, CHILD, &["boarding"]) {
        return;
    }
    tests::with_game_role(
        tests::fixture_root(),
        ExecutionRole::DedicatedServer,
        |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.build_registries();
                game.lan_host(
                    lp,
                    LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    },
                    NetConfig {
                        listen: false,
                        announce: false,
                        lod_distance: 0,
                        ..NetConfig::lan(0, String::new(), 16)
                    },
                    HubConfig {
                        default_game_mode: 0,
                        guest_commands: false,
                        force_game_mode: false,
                        hardcore: false,
                        view_distance: 2,
                        simulation_distance: 2,
                        allow_flight: true,
                        seed: 0,
                        max_players: 16,
                        integrated: false,
                        levels: game.server.level_shapes.clone(),
                        level_seeds: game.server.levels.0.runtime.seeds(),
                    },
                )
                .unwrap();
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                game.server.next_entity = PLAYER;
                let report = std::env::var_os("SUNRISE_STEERABLE_BOARDING_REPORT");
                let mut rows = serde_json::Map::new();
                for (kind, food) in [
                    ("pig", "minecraft:carrot"),
                    ("strider", "minecraft:warped_fungus"),
                ] {
                    use Passenger::{Empty, Guest, Mob};
                    for (name, passenger, saddled, held, secondary, seats) in [
                        ("empty", Empty, true, None, false, vec!["player"]),
                        ("occupied", Mob, true, None, false, vec!["mob"]),
                        ("secondary", Empty, true, None, true, vec![]),
                        ("occupied_feed", Mob, true, Some(food), false, vec!["mob"]),
                        (
                            "occupied_saddle",
                            Mob,
                            false,
                            Some("minecraft:saddle"),
                            false,
                            vec!["mob"],
                        ),
                        (
                            "player_occupied",
                            Guest,
                            true,
                            None,
                            false,
                            vec!["other_player"],
                        ),
                        (
                            "player_occupied_saddle",
                            Guest,
                            false,
                            Some("minecraft:saddle"),
                            false,
                            vec!["other_player"],
                        ),
                    ] {
                        let label = format!("{kind}/{name}");
                        let observed = scene(
                            game,
                            lp,
                            &format!("minecraft:{kind}"),
                            passenger,
                            saddled,
                            held,
                            secondary,
                        );
                        if report.is_none() {
                            assert_eq!(
                                observed,
                                json!({"seats": seats, "riding": name == "empty",
                                                "held": 0, "saddled": true}),
                                "{label}"
                            );
                        }
                        rows.insert(label, observed);
                    }
                }
                if let Some(path) = report {
                    std::fs::write(path, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
                }
            })
        },
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::Target;
