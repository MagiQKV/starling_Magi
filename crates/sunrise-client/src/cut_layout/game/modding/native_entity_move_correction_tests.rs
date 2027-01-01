//! Small moves through the `entity_move` gate (#2414, ruling 5): a listener's
//! cancel or replacement sends the correction whatever the distance. A walk's
//! step is under «moved wrongly»'s quarter block, and the live run watched a
//! cancelled guest walk 69 steps with no rollback — the threshold let every
//! small cancel through. Built on the real hub: a hosted guest, a packet in
//! its inbox, the hub's own collide path.
use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext};
use std::sync::Arc;
use std::sync::atomic::AtomicI32;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_protocol::packets::play::{Clientbound as C, Serverbound as S};
use sunrise_sim::lan::guest::{InboxItem, SURVIVAL};
use sunrise_sim::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
use sunrise_sim::store::key::EntityKey;

/// A listener that cancels every move.
struct CancelAll;

#[mod_api::__subscriptions]
impl Hooks for CancelAll {
    fn entity_move(&self, _: &dyn LoopContext, _: &mut EntityMoveEvent<'_>) -> Flow {
        Flow::Cancel
    }
}

/// A listener that replaces every move's delta with `0`'s — a step's
/// replacement, equal to the request when the move asked for the same.
struct ReplaceEach([f64; 3]);

#[mod_api::__subscriptions]
impl Hooks for ReplaceEach {
    fn entity_move(&self, _: &dyn LoopContext, event: &mut EntityMoveEvent<'_>) -> Flow {
        *event.delta = self.0;
        Flow::Continue
    }
}

fn mods(listener: impl Hooks + 'static) -> mod_api::Mods {
    vec![mod_api::ModEntry::new("ruler", Box::new(listener))].into()
}

/// A hosted guest over the stone floor at `[0.5, 100.0, 0.5]`, its client's
/// receiver, and where it stands — a boat's driver where `boat`. The harness
/// the small-move correction tests stand on.
fn hosted_guest<R>(
    net: &str,
    boat: bool,
    mods: mod_api::Mods,
    body: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        std::sync::mpsc::Receiver<Out>,
        [f64; 3],
    ) -> R,
) -> R {
    hosted_guest_starting(net, [0.5, 100.0, 0.5], SURVIVAL, boat, mods, body)
}

/// [`hosted_guest`] with the guest's start and game mode of the test's
/// choosing: the round-1 outcomes need a guest standing inside a block and a
/// creative one, on the same harness as the ordinary walks.
fn hosted_guest_starting<R>(
    net: &str,
    starting: [f64; 3],
    mode: i32,
    boat: bool,
    mods: mod_api::Mods,
    body: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        std::sync::mpsc::Receiver<Out>,
        [f64; 3],
    ) -> R,
) -> R {
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        let (rx, at) = game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .0;
            let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 99, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "tick freeze"));
            let at = if boat {
                assert!(game.run_command(
                    lp,
                    &format!(
                        "summon minecraft:oak_boat {} {} {}",
                        starting[0], starting[1], starting[2]
                    )
                ));
                let start = boat_position(lp);
                [start.x, start.y, start.z]
            } else {
                starting
            };
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, net.into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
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
            let (tx, rx) = std::sync::mpsc::channel();
            let guest_entity_id = game.take_entity_id() as i32;
            let key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 1,
                    uuid: 1,
                    entity_id: guest_entity_id,
                    fake: false,
                    name: "Walker".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                key,
                Joined {
                    conn: 1,
                    uuid: 1,
                    name: "Walker".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "unit".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                guest_entity_id,
                at,
                2,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.load_timeout = 0;
            guest.dimension = "minecraft:overworld".into();
            let server = &mut game.server;
            let mut seat = server.players.get_mut(key).unwrap().body_parts();
            seat.seed(at);
            if boat {
                // Seated as the driver, the first seat; its client drives the boat.
                guest.vehicle_good = Some(at);
            }
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut server.players);
            if boat {
                let conn = game.server.lan.as_ref().unwrap().hub.guests[0].conn;
                let boat_id = lp.common.lv.store.base(boat_key(lp)).unwrap().id.get();
                assert!(game.start_riding_target(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Guest(conn),
                    sunrise_gameplay_common::game::commands_common::Target::Boat(boat_id),
                    true
                ));
            }
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .mode_parts()
                .set_mode(
                    sunrise_core::game_mode::GameMode::from_id(mode).expect("a game mode id"),
                );
            game.sync_tick_chunks(lp);
            game.server.ticked_entities_through = game.server.next_entity;
            (rx, at)
        });
        body(game, rx, at)
    })
}

/// The one boat in this level.
fn boat_key(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> EntityKey {
    lp.common
        .lv
        .bodies
        .boats
        .iter()
        .map(|(k, _)| k)
        .next()
        .unwrap()
}

fn boat_position(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec3 {
    lp.common.lv.store.base(boat_key(lp)).unwrap().position()
}

fn guest_position(game: &sunrise_gameplay::game::ServerGame<'_>) -> [f64; 3] {
    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
    game.server
        .players
        .get(key)
        .unwrap()
        .body_view()
        .body
        .position()
}

/// The guest's client walks `by` blocks east: one `MovePlayerPos` in its
/// inbox, through the hub's own packet tick.
fn guest_walks(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    by: f64,
) {
    let from = guest_position(game);
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.inbox.push_back(InboxItem::Packet(
            S::MovePlayerPos(sunrise_protocol::packets::play::MovePlayerPos {
                x: from[0] + by,
                y: from[1],
                z: from[2],
                flags: 1,
            }),
            None,
        ));
    });
    game.tick_lan_ingress(lp);
}

/// The driver's client moves its vehicle `by` blocks east: one
/// `MoveVehicle` in its inbox, through the hub's own packet tick.
fn driver_moves_vehicle(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    by: f64,
) {
    let from = guest_position(game);
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.inbox.push_back(InboxItem::Packet(
            S::MoveVehicle(sunrise_protocol::packets::play::MoveVehicleRequest {
                position: [from[0] + by, from[1], from[2]],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: true,
            }),
            None,
        ));
    });
    game.tick_lan_ingress(lp);
}

/// Whether the guest's client was sent a correction: the teleport the client
/// must acknowledge (`awaiting_teleport`), for the guest's own packet.
fn guest_corrected(game: &sunrise_gameplay::game::ServerGame<'_>) -> bool {
    game.server.lan.as_ref().unwrap().hub.guests[0]
        .awaiting_teleport
        .is_some()
}

/// Whether the flushed packets to the guest's client hold a vehicle put-back
/// (`MoveVehicle` back to where the vehicle was). The tick holds what it
/// sends a guest until its end, so the flush hands the batch over first —
/// one packet or the batch, whichever form it takes.
fn vehicle_put_back(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    rx: &std::sync::mpsc::Receiver<Out>,
) -> bool {
    sunrise_sim::lan::flush_all(
        game.server
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .map(|g| &g.sender),
    );
    rx.try_iter().any(|out| {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            _ => return false,
        };
        bodies.iter().any(|body| {
            let mut r = sunrise_protocol::buf::Reader::new(body);
            let id = r.varint().unwrap();
            matches!(C::decode(id, r.rest()), Ok(C::MoveVehicle(_)))
        })
    })
}

/// A walk's step (0.2, under «moved wrongly»'s quarter block) a listener
/// cancels: the guest keeps its place and the correction goes out — the
/// threshold let the small cancel through before, and the guest's client
/// walked on.
#[test]
#[ignore = "daily"]
fn a_cancelled_small_step_sends_the_guest_a_correction() {
    hosted_guest(
        "entity-move-small-cancel",
        false,
        mods(CancelAll),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    at,
                    "the cancelled small step did not move the guest"
                );
                assert!(
                    guest_corrected(game),
                    "the cancelled small step sent the guest a correction"
                );
            });
        },
    );
}

/// A walk's step (0.2) a listener replaces with half (0.1): the decision is
/// not the request, so the correction goes out however small the difference.
#[test]
#[ignore = "daily"]
fn a_replaced_small_step_sends_the_guest_a_correction() {
    hosted_guest(
        "entity-move-small-replace",
        false,
        mods(ReplaceEach([0.1, 0.0, 0.0])),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    at,
                    "the replaced small step did not move the guest"
                );
                assert!(
                    guest_corrected(game),
                    "the replaced small step sent the guest a correction"
                );
            });
        },
    );
}

/// A replacement equal to the request is no override: the walk's own check
/// decides, and a small step on open floor goes through with no correction.
/// The step is 0.125 — exactly representable, so the listener's write is
/// the request bit for bit; a decimal like 0.2 differs in the last bit of
/// the packet's arithmetic and would be a real replacement.
#[test]
#[ignore = "daily"]
fn a_replacement_equal_to_the_request_sends_no_correction() {
    hosted_guest(
        "entity-move-small-equal",
        false,
        mods(ReplaceEach([0.125, 0.0, 0.0])),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                assert!(
                    !guest_corrected(game),
                    "nothing corrected the guest before its step"
                );
                guest_walks(game, lp, 0.125);
                assert_eq!(
                    guest_position(game),
                    [at[0] + 0.125, at[1], at[2]],
                    "the equal replacement's step went through"
                );
                assert!(
                    !guest_corrected(game),
                    "a replacement equal to the request sends no correction"
                );
            });
        },
    );
}

/// A small step with no listener: vanilla's own check, no correction — the
/// fix must not correct ordinary walking.
#[test]
#[ignore = "daily"]
fn a_small_step_with_no_listener_sends_no_correction() {
    hosted_guest(
        "entity-move-small-plain",
        false,
        Vec::new().into(),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                assert!(
                    !guest_corrected(game),
                    "nothing corrected the guest before its step"
                );
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    [at[0] + 0.2, at[1], at[2]],
                    "the plain small step went through"
                );
                assert!(
                    !guest_corrected(game),
                    "a plain small step sends no correction"
                );
            });
        },
    );
}

/// A boat's small move (0.2 east) a listener cancels: the boat keeps its
/// place and the driver's client gets the vehicle put-back — the same ruling
/// at the vehicle Player site, under the quarter-block threshold.
#[test]
#[ignore = "daily"]
fn a_cancelled_small_vehicle_move_sends_the_driver_a_correction() {
    hosted_guest(
        "entity-move-boat-small-cancel",
        true,
        mods(CancelAll),
        |game, rx, at| {
            game.with_turn(|game, lp| {
                driver_moves_vehicle(game, lp, 0.2);
                assert!(
                    [
                        boat_position(lp).x,
                        boat_position(lp).y,
                        boat_position(lp).z
                    ] == at,
                    "the cancelled small vehicle move did not move the boat"
                );
                assert!(
                    vehicle_put_back(game, &rx),
                    "the cancelled small vehicle move sent the driver a correction"
                );
            });
        },
    );
}

/// A boat's small move a listener replaces with half: the put-back goes to
/// the driver whatever the difference.
#[test]
#[ignore = "daily"]
fn a_replaced_small_vehicle_move_sends_the_driver_a_correction() {
    hosted_guest(
        "entity-move-boat-small-replace",
        true,
        mods(ReplaceEach([0.1, 0.0, 0.0])),
        |game, rx, at| {
            game.with_turn(|game, lp| {
                driver_moves_vehicle(game, lp, 0.2);
                assert!(
                    [
                        boat_position(lp).x,
                        boat_position(lp).y,
                        boat_position(lp).z
                    ] == at,
                    "the replaced small vehicle move did not move the boat"
                );
                assert!(
                    vehicle_put_back(game, &rx),
                    "the replaced small vehicle move sent the driver a correction"
                );
            });
        },
    );
}

/// A vehicle replacement equal to the request: the boat's own check decides,
/// the small move on open water-floor goes through with no put-back. As
/// above, the step is 0.125 so the listener's write is the request bit for
/// bit.
#[test]
#[ignore = "daily"]
fn a_vehicle_replacement_equal_to_the_request_sends_no_correction() {
    hosted_guest(
        "entity-move-boat-small-equal",
        true,
        mods(ReplaceEach([0.125, 0.0, 0.0])),
        |game, rx, at| {
            game.with_turn(|game, lp| {
                driver_moves_vehicle(game, lp, 0.125);
                assert!(
                    [
                        boat_position(lp).x,
                        boat_position(lp).y,
                        boat_position(lp).z
                    ] == [at[0] + 0.125, at[1], at[2]],
                    "the equal replacement's vehicle move went through"
                );
                assert!(
                    !vehicle_put_back(game, &rx),
                    "a vehicle replacement equal to the request sends no correction"
                );
            });
        },
    );
}

/// A creative guest a listener cancels: the refusal of an overridden move is
/// independent of vanilla's creative exemption — that exemption belongs to
/// the distance test alone (review round 1), so the cancel sends the creative
/// guest back all the same.
#[test]
#[ignore = "daily"]
fn a_cancelled_move_of_a_creative_guest_sends_the_correction() {
    hosted_guest_starting(
        "entity-move-creative-cancel",
        [0.5, 100.0, 0.5],
        sunrise_sim::lan::guest::CREATIVE,
        false,
        mods(CancelAll),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    at,
                    "the cancelled move of a creative guest did not move it"
                );
                assert!(
                    guest_corrected(game),
                    "the cancelled move of a creative guest sent the correction"
                );
            });
        },
    );
}

/// A creative guest a listener replaces with half the step: the replacement
/// too is a decision that is not the request, and the creative exemption is
/// not its to spare (review round 1).
#[test]
#[ignore = "daily"]
fn a_replaced_move_of_a_creative_guest_sends_the_correction() {
    hosted_guest_starting(
        "entity-move-creative-replace",
        [0.5, 100.0, 0.5],
        sunrise_sim::lan::guest::CREATIVE,
        false,
        mods(ReplaceEach([0.1, 0.0, 0.0])),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    at,
                    "the replaced move of a creative guest did not move it"
                );
                assert!(
                    guest_corrected(game),
                    "the replaced move of a creative guest sent the correction"
                );
            });
        },
    );
}

/// A guest that starts inside a block (its old box obstructed) a listener
/// cancels: vanilla would hold the correction back from an obstructed start,
/// but that exemption is the distance test's — an overridden move is refused
/// from wherever it starts (review round 1).
#[test]
#[ignore = "daily"]
fn a_cancelled_move_from_an_obstructed_start_sends_the_correction() {
    // The harness's floor fills y=99 with stone; a start at that height
    // stands the guest inside it, its old box overlapping the blocks.
    hosted_guest_starting(
        "entity-move-stuck-cancel",
        [0.5, 99.0, 0.5],
        SURVIVAL,
        false,
        mods(CancelAll),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                guest_walks(game, lp, 0.2);
                assert_eq!(
                    guest_position(game),
                    at,
                    "the cancelled move of a stuck guest did not move it"
                );
                assert!(
                    guest_corrected(game),
                    "the cancelled move from an obstructed start sent the correction"
                );
            });
        },
    );
}

/// A creative guest with no listener keeps vanilla's behaviour: the creative
/// exemption still holds for the distance test (review round 1), so a big
/// step - five blocks, far over the quarter-block threshold - goes through
/// uncorrected.
#[test]
#[ignore = "daily"]
fn a_big_step_of_a_creative_guest_without_a_listener_sends_no_correction() {
    hosted_guest_starting(
        "entity-move-creative-plain",
        [0.5, 100.0, 0.5],
        sunrise_sim::lan::guest::CREATIVE,
        false,
        Vec::new().into(),
        |game, _rx, at| {
            game.with_turn(|game, lp| {
                assert!(
                    !guest_corrected(game),
                    "nothing corrected the guest before its step"
                );
                guest_walks(game, lp, 5.0);
                assert_eq!(
                    guest_position(game),
                    [at[0] + 5.0, at[1], at[2]],
                    "the creative guest's big step went through, as vanilla allows"
                );
                assert!(
                    !guest_corrected(game),
                    "a big step of a creative guest with no listener sends no correction"
                );
            });
        },
    );
}

/// A boat that starts inside a block (its old box obstructed) a listener
/// cancels: the vehicle site's free-old-box exemption is the distance test's
/// too (review round 1), so the driver's put-back goes out from wherever the
/// vehicle starts.
#[test]
#[ignore = "daily"]
fn a_cancelled_vehicle_move_from_an_obstructed_start_sends_the_put_back() {
    // The harness's floor fills y=99 with stone; summoning the boat at that
    // height leaves it inside it, its old box overlapping the blocks.
    hosted_guest_starting(
        "entity-move-boat-stuck-cancel",
        [0.5, 99.0, 0.5],
        SURVIVAL,
        true,
        mods(CancelAll),
        |game, rx, at| {
            game.with_turn(|game, lp| {
                driver_moves_vehicle(game, lp, 0.2);
                assert!(
                    [
                        boat_position(lp).x,
                        boat_position(lp).y,
                        boat_position(lp).z
                    ] == at,
                    "the cancelled vehicle move of a stuck boat did not move it"
                );
                assert!(
                    vehicle_put_back(game, &rx),
                    "the cancelled vehicle move from an obstructed start sent the put-back"
                );
            });
        },
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
