//! `ServerPlayerGameMode.handleBlockBreakAction`: an out-of-range STOP leaves
//! the active dig and its clock alone; ABORT ends the dig without resetting
//! that clock. `ServerGamePacketListenerImpl.handlePlayerAction` queues the ACK
//! even for a refused STOP. `ServerPlayerGameMode.tick` advances active dig
//! feedback without breaking the block (#6853).

use std::sync::Arc;
use sunrise_protocol::packets::play::{self, Serverbound as S};

const CASE: &str = "SUNRISE_STOP_OUT_OF_RANGE_DIG_CASE";
const TEST: &str = "game::server_side::lan_actions_server::packets::stop_out_of_range_dig_tests::issue_6853_out_of_range_stop_keeps_the_active_dig";

/// Start a dig on a real block in reach, make it instant, walk away, then STOP:
/// the guest keeps the dig and the `destroyPos` clock, and the next tick leaves
/// the block intact.
#[test]
#[ignore = "daily"]
fn issue_6853_out_of_range_stop_keeps_the_active_dig() {
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["keep"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = crate::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    let _rx = crate::game::lan::world_spawn_sync_tests::host_for(game);
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.dimension = "minecraft:overworld".into();
        g.position = [0.5, 64.0, 0.5];
    });

    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let torch = game
        .pack
        .assets
        .registry
        .default_state("minecraft:torch")
        .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    let pos = [2, 64, 0];
    game.world.set(pos[0], pos[1], pos[2], stone).unwrap();

    game.lan_guest_packet(
        1,
        S::PlayerAction(play::PlayerAction {
            action: 0,
            pos,
            direction: 1,
            sequence: 1,
        }),
    );
    let start_tick = {
        let host = game.server.lan.as_ref().unwrap();
        let play = host.play.get(&1).expect("the START ran for the guest");
        assert!(play.digging.is_some(), "the in-reach START began a dig");
        assert_eq!(play.destroy_pos, Some(pos), "the START wrote destroyPos");
        assert!(play.mining.is_some(), "the guest's mining state is kept");
        play.dig_start
    };

    // The block becomes instant after START (a hardness-0 block here), which
    // vanilla's active-dig tick only advances feedback for.
    game.world.set(pos[0], pos[1], pos[2], torch).unwrap();
    // Walk well out of block reach, then STOP the same block.
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.position = [64.5, 64.0, 0.5];
    });
    game.lan_guest_packet(
        1,
        S::PlayerAction(play::PlayerAction {
            action: 3,
            pos,
            direction: 1,
            sequence: 2,
        }),
    );

    {
        let host = game.server.lan.as_ref().unwrap();
        assert_eq!(host.hub.guests[0].ack_up_to.get(), 2, "STOP queued its ACK");
        let play = host.play.get(&1).expect("the STOP ran for the guest");
        assert!(
            play.digging.is_some(),
            "an out-of-range STOP must not end the dig"
        );
        assert_eq!(
            play.destroy_pos,
            Some(pos),
            "the dig's clock survives the refused STOP"
        );
        assert_eq!(play.dig_start, start_tick, "START's tick is unchanged");
        assert!(
            play.mining.is_some(),
            "the guest's mining record survives the refused STOP"
        );
    }
    assert_eq!(
        game.common.world.block(pos[0], pos[1], pos[2]),
        torch,
        "the refused STOP leaves the block alone"
    );

    // Return to reach facing the block. The next tick advances the retained
    // dig's feedback only, even though the block is now instant.
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.position = [0.5, 64.0, 0.5];
        g.yaw = -90.0;
        g.pitch = 30.0;
    });
    game.tick_guests();
    let host = game.server.lan.as_ref().unwrap();
    let play = host.play.get(&1).unwrap();
    let mining = play.mining.as_ref().expect("the tick kept the active dig");
    assert_eq!(mining.pos, pos);
    assert_eq!(mining.ticks, 1, "the retained dig received its first tick");
    assert_eq!(
        game.common.world.block(pos[0], pos[1], pos[2]),
        torch,
        "an active dig's tick must not break the block"
    );
}

/// A hosted game with guest 1 at the origin, in reach of `pos` on an empty chunk, facing it.
fn dig_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> crate::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = crate::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    let _rx = crate::game::lan::world_spawn_sync_tests::host_for(game);
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.dimension = "minecraft:overworld".into();
        g.position = [0.5, 64.0, 0.5];
        g.yaw = -90.0;
        g.pitch = 30.0;
    });
    game.world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    fixture
}

fn action(game: &mut crate::game::ServerGame<'_>, action: i32, pos: [i32; 3], sequence: i32) {
    game.lan_guest_packet(
        1,
        S::PlayerAction(play::PlayerAction {
            action,
            pos,
            direction: 1,
            sequence,
        }),
    );
}

/// #7119: `ServerPlayerGameMode` decides creative destruction at START. A guest who turns
/// creative after a survival START keeps that dig, and its tick only advances the dig's
/// feedback: the block is not broken.
#[test]
#[ignore = "daily"]
fn issue_7119_a_guest_turned_creative_keeps_its_dig_and_breaks_nothing_on_the_tick() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::stop_out_of_range_dig_tests::issue_7119_a_guest_turned_creative_keeps_its_dig_and_breaks_nothing_on_the_tick";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["creative"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = dig_game(&mut resources);
    let game = fixture.game_mut();
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let pos = [2, 64, 0];
    game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
    action(game, 0, pos, 1);
    assert!(
        game.server.lan.as_ref().unwrap().play[&1].digging.is_some(),
        "the survival START began a dig"
    );
    game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.game_mode = sunrise_sim::lan::guest::CREATIVE;
    });
    for _ in 0..6 {
        game.tick_guests();
    }
    assert_eq!(
        game.common.world.block(pos[0], pos[1], pos[2]),
        stone,
        "a retained dig's tick breaks nothing, creative or not"
    );
    let play = &game.server.lan.as_ref().unwrap().play[&1];
    assert_eq!(
        play.digging.map(|(at, _)| at),
        Some(pos),
        "the begun dig stays"
    );
}

/// #7119: a survival START whose block breaks at once destroys it and sets only the dig clock:
/// no active dig, no `destroyPos`, so a block planted there afterwards survives a STOP and the
/// next ticks.
#[test]
#[ignore = "daily"]
fn issue_7119_an_instant_start_arms_no_dig() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::stop_out_of_range_dig_tests::issue_7119_an_instant_start_arms_no_dig";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["instant"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = dig_game(&mut resources);
    let game = fixture.game_mut();
    let torch = game
        .pack
        .assets
        .registry
        .default_state("minecraft:torch")
        .unwrap();
    let pos = [2, 64, 0];
    game.world.set(pos[0], pos[1], pos[2], torch).unwrap();
    action(game, 0, pos, 1);
    assert!(
        game.common
            .res
            .facts()
            .is_air(game.common.world.block(pos[0], pos[1], pos[2])),
        "the instant START destroyed the torch"
    );
    {
        let host = game.server.lan.as_ref().unwrap();
        let play = &host.play[&1];
        assert!(play.digging.is_none(), "no active dig");
        assert!(play.mining.is_none(), "no mining record");
        assert_eq!(play.destroy_pos, None, "no destroyPos");
    }
    // A torch planted in the same place survives the guest's STOP and the next ticks.
    game.world.set(pos[0], pos[1], pos[2], torch).unwrap();
    action(game, 3, pos, 2);
    for _ in 0..3 {
        game.tick_guests();
    }
    assert_eq!(game.common.world.block(pos[0], pos[1], pos[2]), torch);
}

/// #7119: an instant START resets only the dig clock, so an earlier begun dig stays as it was: its
/// dig, its `destroyPos` and its mining record, not the instant block's.
#[test]
#[ignore = "daily"]
fn issue_7119_an_instant_start_keeps_an_earlier_dig() {
    const TEST: &str = "game::server_side::lan_actions_server::packets::stop_out_of_range_dig_tests::issue_7119_an_instant_start_keeps_an_earlier_dig";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(TEST, CASE, &["earlier"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = dig_game(&mut resources);
    let game = fixture.game_mut();
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    let torch = game
        .pack
        .assets
        .registry
        .default_state("minecraft:torch")
        .unwrap();
    let (dug, instant) = ([2, 64, 0], [2, 65, 0]);
    game.world.set(dug[0], dug[1], dug[2], stone).unwrap();
    game.world
        .set(instant[0], instant[1], instant[2], torch)
        .unwrap();
    action(game, 0, dug, 1);
    action(game, 0, instant, 2);
    assert!(
        game.common
            .res
            .facts()
            .is_air(game.common.world.block(instant[0], instant[1], instant[2])),
        "the instant START destroyed the torch"
    );
    let play = &game.server.lan.as_ref().unwrap().play[&1];
    assert_eq!(
        play.digging.map(|(at, _)| at),
        Some(dug),
        "the begun dig stays"
    );
    assert_eq!(play.destroy_pos, Some(dug), "its destroyPos stays");
    assert_eq!(
        play.mining.as_ref().map(|m| m.pos),
        Some(dug),
        "its mining record stays"
    );
}
