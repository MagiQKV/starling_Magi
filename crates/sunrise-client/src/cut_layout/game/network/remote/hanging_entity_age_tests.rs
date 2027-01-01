use crate::game::server_side::native_entity_refs::tests::with_client_game;

fn painting_ticks(lp: &sunrise_client_gameplay::game::ClientTurn) -> u32 {
    lp.common.lv.bodies.paintings.iter().next().unwrap().1.ticks
}

fn item_frame_ticks(lp: &sunrise_client_gameplay::game::ClientTurn) -> u32 {
    lp.common
        .lv
        .bodies
        .item_frames
        .iter()
        .next()
        .unwrap()
        .1
        .ticks
}

/// A client's painting lives on `Entity.tickCount`, which its renderer reads as the age: it
/// advances with each running level tick and holds while the level is frozen.
#[test]
#[ignore = "daily"]
fn a_client_painting_ages_with_running_ticks() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (client, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, client, "painting-age-client")
                .unwrap();
            assert!(game.spawn_remote_object(
                lp,
                5,
                "minecraft:painting",
                [0.5, 64.5, 0.5],
                [0.0; 3],
                2
            ));
            assert_eq!(painting_ticks(lp), 0);
            game.tick_remote_entities(lp, true);
            game.tick_remote_entities(lp, true);
            assert_eq!(painting_ticks(lp), 2);
            game.tick_remote_entities(lp, false);
            assert_eq!(painting_ticks(lp), 2);
        });
    });
}

/// A client's item frame lives on `Entity.tickCount`, which its renderer reads as the age: it
/// advances with each running level tick and holds while the level is frozen.
#[test]
#[ignore = "daily"]
fn a_client_item_frame_ages_with_running_ticks() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (client, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(lp, client, "item-frame-age-client")
                .unwrap();
            assert!(game.spawn_remote_object(
                lp,
                6,
                "minecraft:item_frame",
                [0.5, 64.5, 0.5],
                [0.0; 3],
                2
            ));
            assert_eq!(item_frame_ticks(lp), 0);
            game.tick_remote_entities(lp, true);
            game.tick_remote_entities(lp, true);
            assert_eq!(item_frame_ticks(lp), 2);
            game.tick_remote_entities(lp, false);
            assert_eq!(item_frame_ticks(lp), 2);
        });
    });
}
