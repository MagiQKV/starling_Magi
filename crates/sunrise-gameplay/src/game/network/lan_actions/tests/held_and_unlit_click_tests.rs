//! A click or a creative START that would load or light a column on the tick is refused.

use mod_api::ActionRefused;
use std::sync::{Arc, mpsc};
use sunrise_gameplay_common::game::Hit;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::play::{self, Clientbound as C, Serverbound as S};
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::items::ItemStack;
use sunrise_sim::lan::Out;

const CASE: &str = "SUNRISE_HELD_AND_UNLIT_CLICK_CASE";

fn stand_at(game: &mut crate::game::ServerGame<'_>, at: [f64; 3]) {
    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
    let mut body = game.server.players.get_mut(key).unwrap().body_parts();
    body.body.set_position(at);
}

fn chunk(x: i32, z: i32, lit: bool) -> Arc<Chunk> {
    let mut chunk = Chunk::empty(x, z);
    chunk.lit = lit;
    Arc::new(chunk)
}

/// A hosted survival guest 1 at the origin in the overworld, holding two stone, and what it is sent.
fn click_game(
    resources: &mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
) -> (
    crate::game::game_tests::tests::TestServerGame<'_>,
    mpsc::Receiver<Out>,
) {
    let mut fixture = crate::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    let rx = game.with_turn(|game, lp| {
        let rx = crate::game::lan::world_spawn_sync_tests::host_for(game, lp);
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.dimension = "minecraft:overworld".into();
        });
        stand_at(game, [0.5, 64.0, 0.5]);
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        let record = game.server.players.get_mut(key).unwrap();
        record.common.selected = 0;
        record.common.inventory[0] = Some(ItemStack::new("minecraft:stone", 2));
        rx
    });
    sent(&rx);
    (fixture, rx)
}

/// The build-limit overlays and the single-block updates sent since the last call.
fn sent(rx: &mpsc::Receiver<Out>) -> (usize, Vec<[i32; 3]>) {
    let (mut overlays, mut updates) = (0, Vec::new());
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = sunrise_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            match C::decode(id, reader.rest()).unwrap() {
                C::SystemChat(chat) if chat.overlay => overlays += 1,
                C::BlockUpdate(update) => updates.push(update.pos),
                _ => {}
            }
        }
    }
    (overlays, updates)
}

fn stone(game: &crate::game::ServerGame<'_>) -> sunrise_world::registry::BlockStateId {
    game.pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
}

/// Stone clicked on the top face of the block at `[2, 63, 0]`, which places at `[2, 64, 0]`.
fn top_click() -> Hit {
    Hit {
        pos: [2, 63, 0],
        face: [0, 1, 0],
        point: [2.5, 64.0, 0.5],
        inside: false,
    }
}

fn click(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    hit: Hit,
) -> Result<bool, ActionRefused> {
    game.guest_use_item_on(lp, 1, 0, hit, Hand::Main, None)
}

fn held_stone(game: &crate::game::ServerGame<'_>) -> Option<u32> {
    let host = game.server.lan.as_ref().unwrap();
    let play = game.server.players.by_conn(host, 1).unwrap();
    play.common.inventory[0].as_ref().map(|stack| stack.count)
}

fn assert_nothing_used(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    at: [i32; 3],
) {
    assert_ne!(lp.common.lv.world.block(at[0], at[1], at[2]), stone(game));
    assert_eq!(held_stone(game), Some(2), "the stone is kept");
    let asked = crate::game::advancements::block_use_recording::SEEN.with_borrow(|seen| seen.len());
    assert_eq!(asked, 0, "no block-use trigger ran");
}

/// The click is refused with `told` build-limit overlays, and both predicted blocks are sent back.
fn assert_refused(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    rx: &mpsc::Receiver<Out>,
    result: Result<bool, ActionRefused>,
    hit: Hit,
    told: usize,
) {
    assert_eq!(result, Err(ActionRefused::Protected));
    assert_nothing_used(game, lp, hit.beside());
    assert_eq!(sent(rx), (told, vec![hit.pos, hit.beside()]));
}

/// The same click, once nothing holds it back, places the stone and uses one up.
fn assert_placed(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    result: Result<bool, ActionRefused>,
    at: [i32; 3],
) {
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(lp.common.lv.world.block(at[0], at[1], at[2]), stone(game));
    assert_eq!(held_stone(game), Some(1), "one stone is used up");
}

/// Runs `run` with the level's streamer live, where a load of a missing column would be asked for.
fn with_live_streamer<R>(
    lp: &mut crate::game::server_side::ServerTurn,
    run: impl FnOnce(&mut crate::game::server_side::ServerTurn) -> R,
) -> R {
    let paused = lp.lv.streaming.paused;
    lp.lv.streaming.paused = false;
    let result = run(lp);
    lp.lv.streaming.paused = paused;
    result
}

fn assert_not_loaded(
    lp: &crate::game::server_side::ServerTurn,
    column: (i32, i32),
    tickets_before: bool,
) {
    assert!(
        lp.common.lv.world.chunks.get(&column).is_none(),
        "the column was loaded"
    );
    assert_eq!(
        lp.lv.streaming.has_unknown_tickets(),
        tickets_before,
        "a load of the column was asked for"
    );
}

/// `handleUseItemOn` with `awaitingPositionFromClient` set uses nothing until the client accepts it.
#[test]
#[ignore = "daily"]
fn a_click_waits_for_the_awaited_teleport() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::held_and_unlit_click_tests::a_click_waits_for_the_awaited_teleport";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["teleport"]) {
        return;
    }
    let mut resources = None;
    let (mut fixture, rx) = click_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let ground = stone(game);
        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, true));
        lp.common.lv.world.set(2, 63, 0, ground).unwrap();
        let _recording = crate::game::advancements::block_use_recording::Recording::start();
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.awaiting_teleport = Some((1, [0.5, 64.0, 0.5]));
        });
        let result = click(game, lp, top_click());
        assert_refused(game, lp, &rx, result, top_click(), 1);
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.awaiting_teleport = None;
        });
        let result = click(game, lp, top_click());
        assert_placed(game, lp, result, [2, 64, 0]);
    });
}

/// A player held by a `tp` or a portal (`landing`) uses nothing, as one with a teleport to accept.
#[test]
#[ignore = "daily"]
fn a_click_waits_while_the_guest_is_landing() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::held_and_unlit_click_tests::a_click_waits_while_the_guest_is_landing";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["landing"]) {
        return;
    }
    let mut resources = None;
    let (mut fixture, rx) = click_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let ground = stone(game);
        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, true));
        lp.common.lv.world.set(2, 63, 0, ground).unwrap();
        let _recording = crate::game::advancements::block_use_recording::Recording::start();
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.landing = true;
        });
        assert!(
            game.server.lan.as_ref().unwrap().hub.guests[0]
                .awaiting_teleport
                .is_none()
        );
        let result = click(game, lp, top_click());
        assert_refused(game, lp, &rx, result, top_click(), 1);
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.landing = false;
        });
        let result = click(game, lp, top_click());
        assert_placed(game, lp, result, [2, 64, 0]);
    });
}

/// A click on an unlit or unloaded column is refused quietly, and one into an unlit neighbour places nothing.
#[test]
#[ignore = "daily"]
fn a_click_on_an_unlit_or_unloaded_column_is_refused() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::held_and_unlit_click_tests::a_click_on_an_unlit_or_unloaded_column_is_refused";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["unlit"]) {
        return;
    }
    let mut resources = None;
    let (mut fixture, rx) = click_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let ground = stone(game);
        let _recording = crate::game::advancements::block_use_recording::Recording::start();

        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, false));
        lp.common.lv.world.set(2, 63, 0, ground).unwrap();
        let result = with_live_streamer(lp, |lp| click(game, lp, top_click()));
        assert_refused(game, lp, &rx, result, top_click(), 0);

        lp.common.lv.world.chunks.remove(&(0, 0));
        let tickets = lp.lv.streaming.has_unknown_tickets();
        let result = with_live_streamer(lp, |lp| click(game, lp, top_click()));
        assert_refused(game, lp, &rx, result, top_click(), 0);
        assert_not_loaded(lp, (0, 0), tickets);

        stand_at(game, [14.5, 64.0, 0.5]);
        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, true));
        lp.common.lv.world.chunks.insert((1, 0), chunk(1, 0, false));
        lp.common.lv.world.set(15, 63, 0, ground).unwrap();
        let east = Hit {
            pos: [15, 63, 0],
            face: [1, 0, 0],
            point: [16.0, 63.5, 0.5],
            inside: false,
        };
        let result = with_live_streamer(lp, |lp| click(game, lp, east));
        assert_eq!(result, Ok(true));
        assert!(game.server.use_failed);
        assert_nothing_used(game, lp, [16, 63, 0]);

        lp.common.lv.world.chunks.insert((1, 0), chunk(1, 0, true));
        let result = with_live_streamer(lp, |lp| click(game, lp, east));
        assert!(!game.server.use_failed);
        assert_placed(game, lp, result, [16, 63, 0]);
    });
}

fn start(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    pos: [i32; 3],
    sequence: i32,
) {
    game.lan_guest_packet(
        lp,
        1,
        S::PlayerAction(play::PlayerAction {
            action: 0,
            pos,
            direction: 1,
            sequence,
        }),
    );
}

fn acked(game: &crate::game::ServerGame<'_>) -> i32 {
    game.server.lan.as_ref().unwrap().hub.guests[0]
        .ack_up_to
        .get()
}

/// A creative START destroys at once, but not while the guest is held or its column is not loaded.
#[test]
#[ignore = "daily"]
fn a_creative_start_never_loads_a_column_on_the_tick() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::held_and_unlit_click_tests::a_creative_start_never_loads_a_column_on_the_tick";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["creative"]) {
        return;
    }
    let mut resources = None;
    let (mut fixture, _rx) = click_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let block = stone(game);
        let pos = [2, 64, 0];
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        {
            let mut mode = game.server.players.get_mut(key).unwrap().mode_parts();
            mode.set_mode(sunrise_core::game_mode::GameMode::Creative);
            mode.abilities.update_for_mode(1);
        }
        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, true));
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], block)
            .unwrap();

        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.landing = true;
        });
        start(game, lp, pos, 1);
        assert_eq!(acked(game), 1, "the held START is still acknowledged");
        assert_eq!(lp.common.lv.world.block(pos[0], pos[1], pos[2]), block);
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.landing = false;
        });
        start(game, lp, pos, 2);
        assert_ne!(
            lp.common.lv.world.block(pos[0], pos[1], pos[2]),
            block,
            "the same START destroys the block once the guest is free"
        );

        lp.common.lv.world.chunks.insert((0, 0), chunk(0, 0, false));
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], block)
            .unwrap();
        start(game, lp, pos, 3);
        assert_ne!(
            lp.common.lv.world.block(pos[0], pos[1], pos[2]),
            block,
            "a loaded column that is not lit yet is broken in at once"
        );

        lp.common.lv.world.chunks.remove(&(0, 0));
        let tickets = lp.lv.streaming.has_unknown_tickets();
        with_live_streamer(lp, |lp| start(game, lp, pos, 4));
        assert_not_loaded(lp, (0, 0), tickets);
    });
}
