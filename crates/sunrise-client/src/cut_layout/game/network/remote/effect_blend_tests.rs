//! Ordinary effect blends through the public handle and the client's packet/countdown paths.
#![cfg(feature = "client")]
use crate::game::server_side::native_entity_refs::tests::with_client_game;
use mod_api::LivingRef;
use mod_platform::__private::part_tests::effect_key;
use sunrise_core::geometry::Vec3;
use sunrise_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound as C},
};
use sunrise_sim::motion::PlayerMotion;

fn with_client(
    test: impl FnOnce(&mut sunrise_client_gameplay::game::ClientGame<'_>, LivingRef, i32),
) {
    with_client_game(|game| {
        let (living, speed) = game.with_here(|game, lp| {
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "BlendLifecycleTest")
                .unwrap();
            let remote = game.client.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            let speed = remote
                .builtin
                .get("minecraft:mob_effect")
                .unwrap()
                .id("minecraft:speed")
                .unwrap();
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            let living = game.living(lp, game.entity(lp, 7).unwrap()).unwrap();
            (living, speed)
        });
        test(game, living, speed);
    });
}

fn update(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    effect: i32,
    duration: i32,
    flags: i8,
) {
    game.handle_packet(
        lp,
        C::UpdateMobEffect(play::UpdateMobEffect {
            id: 7,
            effect,
            amplifier: 0,
            duration,
            flags,
        }),
    )
    .unwrap();
}

fn remove(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    effect: i32,
) {
    game.handle_packet(
        lp,
        C::RemoveMobEffect(play::RemoveMobEffect { id: 7, effect }),
    )
    .unwrap();
}

fn assert_blend(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &sunrise_client_gameplay::game::ClientTurn,
    living: LivingRef,
    expected: [f32; 6],
) {
    // Vanilla Mth.lerp does not clamp partial ticks, even outside a frame.
    for (partial, expected) in [-1.0, 0.0, 0.25, 0.5, 1.0, 2.0].into_iter().zip(expected) {
        assert_eq!(
            living.effect_blend_factor(
                &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp },
                effect_key("minecraft:speed"),
                partial
            ),
            Some(expected),
            "partial tick {partial}"
        );
    }
    assert!(
        living
            .effect_blend_factor(
                &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp },
                effect_key("speed"),
                f32::NAN
            )
            .unwrap()
            .is_nan()
    );
}

#[test]
#[ignore = "daily"]
fn ordinary_effect_blends_follow_the_client_lifecycle() {
    with_client(|game, living, speed| {
        game.with_here(|game, lp| {
            assert_eq!(
                living.effect_blend_factor(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    effect_key("speed"),
                    f32::NAN
                ),
                Some(0.0)
            );
            // Independent expected factors from vanilla 26.3 BlendState: its
            // constructor starts at (0, 0); tickClient counts down before blending.
            for duration in [3, -1] {
                update(game, lp, speed, duration, 10);
                assert_blend(game, lp, living, [0.0; 6]);
                // Repeated reads before ticking cannot start or advance a blend.
                assert_blend(game, lp, living, [0.0; 6]);
                game.tick_client_effects(lp);
                assert_blend(game, lp, living, [-1.0, 0.0, 0.25, 0.5, 1.0, 2.0]);
                game.tick_client_effects(lp);
                assert_blend(game, lp, living, [1.0; 6]);
                if duration == 3 {
                    game.tick_client_effects(lp);
                    assert_eq!(
                        living
                            .effect(
                                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                    g: game,
                                    lp: &*lp
                                },
                                effect_key("speed")
                            )
                            .unwrap()
                            .duration,
                        0
                    );
                    assert_blend(game, lp, living, [2.0, 1.0, 0.75, 0.5, 0.0, -1.0]);
                    game.tick_client_effects(lp);
                    assert_blend(game, lp, living, [0.0; 6]);
                }
                remove(game, lp, speed);
                assert_eq!(
                    living.effect_blend_factor(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        effect_key("speed"),
                        0.5
                    ),
                    Some(0.0)
                );
            }
            // A duration of one expires before its first blend tick can rise.
            for duration in [0, 1] {
                update(game, lp, speed, duration, 10);
                assert_blend(game, lp, living, [0.0; 6]);
                game.tick_client_effects(lp);
                assert_blend(game, lp, living, [0.0; 6]);
                remove(game, lp, speed);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn ordinary_effect_first_read_does_not_restart_the_blend() {
    for duration in [100, -1] {
        for ticks in [1, 2] {
            with_client(|game, living, speed| {
                game.with_here(|game, lp| {
                    update(game, lp, speed, duration, 10);
                    for _ in 0..ticks {
                        game.tick_client_effects(lp);
                    }
                    // No earlier query, even for a missing effect, in this Game.
                    assert_blend(
                        game,
                        lp,
                        living,
                        if ticks == 1 {
                            [-1.0, 0.0, 0.25, 0.5, 1.0, 2.0]
                        } else {
                            [1.0; 6]
                        },
                    );
                });
            });
        }
    }
}

#[test]
#[ignore = "daily"]
fn ordinary_effect_infinite_partial_ticks_follow_the_blend_direction() {
    with_client(|game, living, speed| {
        game.with_here(|game, lp| {
            update(game, lp, speed, 100, 10);
            // Mth.lerp: infinite partial ticks produce NaN for a flat blend,
            // but signed infinities when the two factors differ.
            for partial in [f32::INFINITY, f32::NEG_INFINITY] {
                assert!(
                    living
                        .effect_blend_factor(
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp
                            },
                            effect_key("speed"),
                            partial
                        )
                        .unwrap()
                        .is_nan()
                );
            }
            game.tick_client_effects(lp);
            assert_eq!(
                living.effect_blend_factor(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    effect_key("speed"),
                    f32::INFINITY
                ),
                Some(f32::INFINITY)
            );
            assert_eq!(
                living.effect_blend_factor(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    effect_key("speed"),
                    f32::NEG_INFINITY
                ),
                Some(f32::NEG_INFINITY)
            );
            game.tick_client_effects(lp);
            for partial in [f32::INFINITY, f32::NEG_INFINITY] {
                assert!(
                    living
                        .effect_blend_factor(
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp
                            },
                            effect_key("speed"),
                            partial
                        )
                        .unwrap()
                        .is_nan()
                );
            }
            update(game, lp, speed, 1, 10);
            game.tick_client_effects(lp);
            assert_eq!(
                living.effect_blend_factor(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    effect_key("speed"),
                    f32::INFINITY
                ),
                Some(f32::NEG_INFINITY)
            );
            assert_eq!(
                living.effect_blend_factor(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    effect_key("speed"),
                    f32::NEG_INFINITY
                ),
                Some(f32::INFINITY)
            );
            remove(game, lp, speed);
            for partial in [f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(
                    living.effect_blend_factor(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        effect_key("speed"),
                        partial
                    ),
                    Some(0.0)
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn ordinary_effect_packets_preserve_or_skip_the_blend() {
    with_client(|game, living, speed| {
        game.with_here(|game, lp| {
            // forceAddEffect copies the old blend, even when shouldBlend is false.
            update(game, lp, speed, 100, 10);
            update(game, lp, speed, 200, 2);
            assert_blend(game, lp, living, [0.0; 6]);
            game.tick_client_effects(lp);
            update(game, lp, speed, -1, 2);
            assert_blend(game, lp, living, [-1.0, 0.0, 0.25, 0.5, 1.0, 2.0]);
            game.tick_client_effects(lp);
            update(game, lp, speed, 1, 10);
            assert_blend(game, lp, living, [1.0; 6]);
            game.tick_client_effects(lp);
            assert_blend(game, lp, living, [2.0, 1.0, 0.75, 0.5, 0.0, -1.0]);
            update(game, lp, speed, 100, 10);
            assert_blend(game, lp, living, [2.0, 1.0, 0.75, 0.5, 0.0, -1.0]);
            game.tick_client_effects(lp);
            assert_blend(game, lp, living, [-1.0, 0.0, 0.25, 0.5, 1.0, 2.0]);
            remove(game, lp, speed);
            // A genuinely new, unblended packet starts at its target immediately.
            for duration in [100, -1, 1, 0] {
                update(game, lp, speed, duration, 2);
                assert_blend(game, lp, living, [if duration == 0 { 0.0 } else { 1.0 }; 6]);
                if duration == 1 {
                    game.tick_client_effects(lp);
                    assert_blend(game, lp, living, [2.0, 1.0, 0.75, 0.5, 0.0, -1.0]);
                }
                remove(game, lp, speed);
            }
            // Removing and re-adding the same id gets a fresh instance's blend.
            update(game, lp, speed, 100, 10);
            assert_blend(game, lp, living, [0.0; 6]);
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
