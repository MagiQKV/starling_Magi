//! After `hanging_break` returns without cancelling, the game finds the item frame or painting
//! again by id: one a listener removed neither breaks nor is removed again, and an empty frame it
//! filled stays.
use crate::game::server_side::hook_meddler_tests::with_meddler;
use sunrise_sim::store::key::EntityKey;

#[test]
#[ignore = "daily"]
fn a_frame_the_listener_removed_does_not_break() {
    with_meddler(
        |host| {
            assert!(
                host.commands()
                    .run_command("kill @e[type=minecraft:item_frame]")
            );
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "summon minecraft:item_frame 8 100 8 {Facing:3b}"));
                assert!(game.run_command(lp, "summon minecraft:item_frame 12 100 8 {Facing:3b}"));
                let dropped = lp.common.lv.bodies.items.iter().len();
                let frames: Vec<EntityKey> = lp
                    .common
                    .lv
                    .bodies
                    .item_frames
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                gate.arm();
                assert!(
                    !game.break_frame_by(lp, frames[1], None),
                    "the frame was gone"
                );
                assert!(gate.fired());
                assert!(lp.common.lv.bodies.item_frames.iter().len() == 0);
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    dropped,
                    "nothing dropped"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_painting_the_listener_removed_is_not_removed_again() {
    with_meddler(
        |host| {
            assert!(
                host.commands()
                    .run_command("kill @e[type=minecraft:painting]")
            );
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "summon minecraft:painting 8 100 8 {facing:0b}"));
                assert!(game.run_command(lp, "summon minecraft:painting 20 100 8 {facing:0b}"));
                let paintings: Vec<EntityKey> = lp
                    .common
                    .lv
                    .bodies
                    .paintings
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                gate.arm();
                assert!(
                    !game.break_painting_by(lp, paintings[1], false, None),
                    "the painting was gone"
                );
                assert!(gate.fired());
                assert!(lp.common.lv.bodies.paintings.iter().len() == 0);
            });
        },
    );
}

const FILL: &str =
    "item replace entity @e[type=minecraft:item_frame,limit=1] container.0 with minecraft:stick";

#[test]
#[ignore = "daily"]
fn a_frame_the_listener_filled_does_not_break_by_a_kill() {
    with_meddler(
        |host| {
            assert!(host.commands().run_command(FILL));
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "summon minecraft:item_frame 8 100 8 {Facing:3b}"));
                let dropped = lp.common.lv.bodies.items.iter().len();
                let frames: Vec<EntityKey> = lp
                    .common
                    .lv
                    .bodies
                    .item_frames
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                gate.arm();
                assert!(
                    !game.break_frame_by(lp, frames[0], None),
                    "the frame was filled"
                );
                assert!(gate.fired());
                assert_eq!(
                    lp.common.lv.bodies.item_frames.iter().len(),
                    1,
                    "the frame stays"
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .item_frames
                        .get(frames[0])
                        .unwrap()
                        .item
                        .is_some()
                );
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    dropped,
                    "nothing dropped"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_frame_the_listener_filled_survives_the_loss_of_its_support() {
    with_meddler(
        |host| {
            assert!(host.commands().run_command(FILL));
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                // No wall behind it: the survival check fails when its interval is up.
                assert!(game.run_command(lp, "summon minecraft:item_frame 8 100 8 {Facing:3b}"));
                let frames: Vec<EntityKey> = lp
                    .common
                    .lv
                    .bodies
                    .item_frames
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                lp.common
                    .lv
                    .bodies
                    .item_frames
                    .get_mut(frames[0])
                    .unwrap()
                    .check_interval = 99;
                let dropped = lp.common.lv.bodies.items.iter().len();
                gate.arm();
                game.tick_item_frame_body(lp, frames[0]).unwrap();
                assert!(gate.fired());
                assert_eq!(
                    lp.common.lv.bodies.item_frames.iter().len(),
                    1,
                    "the frame stays"
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .item_frames
                        .get(frames[0])
                        .unwrap()
                        .item
                        .is_some()
                );
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    dropped,
                    "nothing dropped"
                );
            });
        },
    );
}
