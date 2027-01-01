use crate::game::creatures::loaded_arrow_shot_tests::start_events;
use crate::game::creatures::loaded_arrow_shot_tests::stop_events;
use crate::game::creatures::loaded_arrow_shot_tests::take_shots;
use crate::game::creatures::loaded_arrow_shot_tests::with_game;
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_sim::store::key::EntityKey;

fn rocket_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    let mut keys: Vec<_> = lp
        .common
        .lv
        .bodies
        .rockets
        .iter()
        .map(|(key, _)| key)
        .collect();
    keys.sort_by(|a, b| {
        let x = |key| lp.common.lv.store.base(key).unwrap().position().x;
        x(*a).total_cmp(&x(*b))
    });
    keys
}

fn tick_rockets(game: &mut ServerGame<'_>, lp: &mut ServerTurn, keys: &[EntityKey]) {
    for key in keys {
        game.tick_rocket_body(lp, *key).unwrap();
    }
}

/// #14318: a falling angled rocket posts HIT_GROUND on landing; one in water splashes once.
#[test]
#[ignore = "daily"]
fn a_falling_rocket_hits_the_ground_and_one_in_water_splashes() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "setblock 20 200 10 water"));
        for x in [6, 20] {
            assert!(game.run_command(lp, &format!(
            "summon firework_rocket {x}.5 202 10.5 {{LifeTime:100,HasBeenShot:1b,ShotAtAngle:1b,Motion:[0d,-0.5d,0d]}}"
        )));
        }
        game.start_audio_capture();
        start_events();
        let mut falls = Vec::new();
        let keys = rocket_keys(lp);
        for _ in 0..6 {
            tick_rockets(game, lp, &keys);
            falls.push(lp.common.lv.bodies.rockets.get(keys[0]).unwrap().fall_distance);
        }
        let events: Vec<_> = sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|v| {
                std::mem::take(v.borrow_mut().as_mut().unwrap())
                    .into_iter()
                    .map(|e| (e.0, e.1[0].floor() as i32))
                    .filter(|e| matches!(e.0, "minecraft:hit_ground" | "minecraft:splash"))
                    .collect()
            });
        stop_events();
        // The fourth move ends on the stone without a collision; the fifth lands.
        assert_eq!(falls, [0.5, 1.0, 1.5, 2.0, 0.0, 0.0]);
        assert_eq!(
            lp.common.lv.bodies.rockets.get(keys[1]).unwrap().fall_distance,
            0.0
        );
        assert_eq!(
            events,
            [("minecraft:splash", 20), ("minecraft:hit_ground", 6)]
        );
        assert_eq!(
            game.server
                .pending_sounds
                .iter()
                .filter(|s| s.event == "minecraft:entity.generic.splash")
                .count(),
            1
        );
        game.stop_audio_capture();
    });
    });
}

/// `projectile_shoot` on its first tick, once; one loaded shot posts none.
/// `FireworkRocketEntity.tick`'s launch sound skips a silent one.
#[test]
#[ignore = "daily"]
fn a_rocket_posts_its_shot_once_and_a_silent_one_launches_quietly() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let launch = "minecraft:entity.firework_rocket.launch";
            assert!(game.run_command(
                lp,
                "summon firework_rocket 6.5 201.5 10.5 {LifeTime:100,Silent:1b,NoGravity:1b}"
            ));
            assert!(game.run_command(
                lp,
                "summon firework_rocket 9.5 201.5 10.5 {LifeTime:100,HasBeenShot:1b}"
            ));
            assert!(
                lp.common
                    .lv
                    .bodies
                    .rockets
                    .iter()
                    .all(|(key, r)| r.has_been_shot
                        == (lp.common.lv.store.base(key).unwrap().position().x == 9.5))
            );
            let keys = rocket_keys(lp);
            game.start_audio_capture();
            start_events();
            tick_rockets(game, lp, &keys);
            let first = take_shots();
            tick_rockets(game, lp, &keys);
            let second = take_shots();
            stop_events();
            assert_eq!(
                first,
                vec![("minecraft:projectile_shoot", [6.5, 201.5, 10.5], None)]
            );
            assert!(second.is_empty());
            assert!(
                lp.common
                    .lv
                    .bodies
                    .rockets
                    .iter()
                    .all(|(_, r)| r.has_been_shot)
            );
            // Only the rocket that isn't silent launches with a sound.
            assert_eq!(
                game.server
                    .pending_sounds
                    .iter()
                    .filter(|s| s.event == launch)
                    .count(),
                1
            );
            game.stop_audio_capture();
        });
    });
}
