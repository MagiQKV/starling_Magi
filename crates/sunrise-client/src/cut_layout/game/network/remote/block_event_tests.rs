//! `Level.blockEvent` runs on the block at the position and never reads the packet's block id.
#![cfg(feature = "client")]
use crate::game::server_side::native_entity_refs::tests::with_client_game;
use sunrise_protocol::packets::play::{BlockEvent, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_chest_lid_opens_for_a_block_event_that_names_another_block() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, pipe, "Lid").unwrap();
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            lp.common.lv.world.set(1, 64, 1, chest).unwrap();
            // Vanilla's registry puts the air block at 0, so this event names a block that is not the chest.
            game.apply_packet(
                lp,
                C::BlockEvent(BlockEvent {
                    pos: [1, 64, 1],
                    b0: 1,
                    b1: 1,
                    block: 0,
                }),
            )
            .unwrap();
            assert!(game.client.be_anims.chests[&[1, 64, 1]].should_be_open);
            game.apply_packet(
                lp,
                C::BlockEvent(BlockEvent {
                    pos: [1, 64, 1],
                    b0: 1,
                    b1: 0,
                    block: 0,
                }),
            )
            .unwrap();
            assert!(!game.client.be_anims.chests[&[1, 64, 1]].should_be_open);
        });
    });
}
