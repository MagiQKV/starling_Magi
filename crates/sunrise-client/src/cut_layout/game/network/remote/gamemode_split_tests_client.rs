use crate::game::remote::abilities::gamemode_split_tests::SELF_NAME;
use crate::game::remote::abilities::gamemode_split_tests::SELF_UUID;
use crate::game::remote::abilities::gamemode_split_tests::abilities_packet;
use crate::game::remote::abilities::gamemode_split_tests::assert_row_core;
use crate::game::remote::abilities::gamemode_split_tests::drain_sent_abilities;
use crate::game::remote::abilities::gamemode_split_tests::install_stone_floor;
use crate::game::remote::abilities::gamemode_split_tests::login_packet;
use crate::game::remote::abilities::gamemode_split_tests::mode_id_from_name;
use crate::game::remote::abilities::gamemode_split_tests::oracle_witness;
use crate::game::remote::abilities::gamemode_split_tests::player_info_add_mode;
use crate::game::remote::abilities::gamemode_split_tests::position_packet;
use crate::game::remote::abilities::gamemode_split_tests::run_local_tick;
use crate::game::remote::abilities::gamemode_split_tests::spawn_info;
use crate::game::server_side::native_entity_refs::tests::with_client_game;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Screen;
use sunrise_protocol::connection::ConnReader;
use sunrise_protocol::packets::play;
use sunrise_protocol::packets::play::Clientbound as C;

pub(crate) fn run_resolved_player_info_retains_identity_across_remove_and_readd_26_3() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::abilities::gamemode_split_tests::resolved_player_info_retains_identity_across_remove_and_readd_26_3",
        || {
            let witness = oracle_witness();
            assert_eq!(witness["version"].as_str(), Some("26.3"));
            let rows = witness["scenarios"]["resolved_player_info_retention"]
                .as_array()
                .unwrap();

            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (mut peer, _writer) = setup_client(game, lp, 3, None, [0.5, 64.0, 0.5]);
                    game.handle_packet(lp, abilities_packet(0x00, 0.05, 0.10))
                        .unwrap();
                    let _ = drain_sent_abilities(game, lp, &mut peer);

                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[0], true, Some(&sent));

                    game.handle_packet(lp, player_info_add_mode(SELF_UUID, SELF_NAME, 3))
                        .unwrap();
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[1], true, Some(&sent));

                    game.handle_packet(
                        lp,
                        C::PlayerInfoRemove(play::PlayerInfoRemove {
                            uuids: vec![SELF_UUID],
                        }),
                    )
                    .unwrap();
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[2], true, Some(&sent));

                    game.handle_packet(lp, player_info_add_mode(SELF_UUID, SELF_NAME, 2))
                        .unwrap();
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[3], true, Some(&sent));

                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: spawn_info(2, None),
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    game.handle_packet(lp, position_packet(2, [0.5, 64.0, 0.5]))
                        .unwrap();
                    {
                        let remote = game.client.remote.as_mut().unwrap();
                        remote.loaded_sent = true;
                        remote.level_load.finish();
                    }
                    game.client.screen = Screen::Playing;
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[4], true, Some(&sent));

                    assert_eq!(rows.len(), 7);
                    // #3: Respawn clears own_player_info and must leave it unresolved across Respawn
                    // and PlayerPosition until the replacement player first reads it.
                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: spawn_info(0, None),
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    assert!(
                        game.client
                            .remote
                            .as_ref()
                            .unwrap()
                            .own_player_info
                            .get()
                            .is_none(),
                        "Respawn must leave the replacement player's PlayerInfo cache unresolved"
                    );
                    game.handle_packet(lp, position_packet(3, [0.5, 64.0, 0.5]))
                        .unwrap();
                    assert!(
                        game.client
                            .remote
                            .as_ref()
                            .unwrap()
                            .own_player_info
                            .get()
                            .is_none(),
                        "PlayerPosition must not eagerly resolve PlayerInfo before first read"
                    );
                    {
                        let remote = game.client.remote.as_mut().unwrap();
                        remote.loaded_sent = true;
                        remote.level_load.finish();
                    }
                    game.client.screen = Screen::Playing;
                    game.handle_packet(
                        lp,
                        C::PlayerInfoRemove(play::PlayerInfoRemove {
                            uuids: vec![SELF_UUID],
                        }),
                    )
                    .unwrap();
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[5], true, Some(&sent));

                    game.handle_packet(lp, player_info_add_mode(SELF_UUID, SELF_NAME, 1))
                        .unwrap();
                    run_local_tick(game, lp);
                    let sent = drain_sent_abilities(game, lp, &mut peer);
                    assert_row_core(game, lp, &rows[6], true, Some(&sent));
                });
            });
        },
    );
}

pub(crate) fn run_split_local_and_player_info_physics_matrix_26_3() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::remote::abilities::gamemode_split_tests::split_local_and_player_info_physics_matrix_26_3",
        || {
            let witness = oracle_witness();
            assert_eq!(witness["version"].as_str(), Some("26.3"));
            let rows = witness["scenarios"]["split_mode_physics_matrix"]
                .as_array()
                .unwrap();
            assert_eq!(rows.len(), 48);

            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (mut peer, _writer) = super::super::tests::connect_menu_test(game, lp);
                    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();

                    let modes = ["survival", "creative", "adventure", "spectator"];
                    let info_modes: [Option<&str>; 5] = [
                        None,
                        Some("survival"),
                        Some("creative"),
                        Some("adventure"),
                        Some("spectator"),
                    ];
                    let mut row_idx = 0;

                    for local in modes {
                        for info in info_modes {
                            for may_fly in [false, true] {
                                {
                                    let remote = game.client.remote.as_mut().unwrap();
                                    remote.profile = SELF_UUID;
                                    remote.profile_name = SELF_NAME.into();
                                    remote.tab_players.clear();
                                    remote.tab_game_modes.clear();
                                    remote.listed.clear();
                                    remote.own_player_info = std::cell::OnceCell::new();
                                    remote.has_logical_player = false;
                                }
                                lp.common.pl.player.clear();
                                game.handle_packet(
                                    lp,
                                    login_packet(83081, mode_id_from_name(local), None),
                                )
                                .unwrap();
                                install_stone_floor(game, lp);
                                if let Some(info_name) = info {
                                    game.handle_packet(
                                        lp,
                                        player_info_add_mode(
                                            SELF_UUID,
                                            SELF_NAME,
                                            mode_id_from_name(info_name),
                                        ),
                                    )
                                    .unwrap();
                                }
                                game.handle_packet(lp, position_packet(1, [0.5, 64.0, 0.5]))
                                    .unwrap();
                                lp.common.pl.player.as_mut().unwrap().ground.on_ground = true;
                                game.handle_packet(
                                    lp,
                                    abilities_packet(if may_fly { 0x04 } else { 0x00 }, 0.05, 0.10),
                                )
                                .unwrap();
                                {
                                    let remote = game.client.remote.as_mut().unwrap();
                                    remote.loaded_sent = true;
                                    remote.level_load.finish();
                                }
                                game.client.screen = Screen::Playing;
                                let _ = drain_sent_abilities(game, lp, &mut peer);

                                for _ in 0..3 {
                                    run_local_tick(game, lp);
                                }
                                let sent = drain_sent_abilities(game, lp, &mut peer);
                                assert_row_core(game, lp, &rows[row_idx], true, Some(&sent));
                                row_idx += 1;
                            }
                        }
                    }

                    // 8 landing rows: flying=true with downward velocity -0.1 into stone floor at y=64.0.
                    for local in modes {
                        for info_name in ["adventure", "spectator"] {
                            {
                                let remote = game.client.remote.as_mut().unwrap();
                                remote.profile = SELF_UUID;
                                remote.profile_name = SELF_NAME.into();
                                remote.tab_players.clear();
                                remote.tab_game_modes.clear();
                                remote.listed.clear();
                                remote.own_player_info = std::cell::OnceCell::new();
                                remote.has_logical_player = false;
                            }
                            lp.common.pl.player.clear();
                            game.handle_packet(
                                lp,
                                login_packet(83081, mode_id_from_name(local), None),
                            )
                            .unwrap();
                            install_stone_floor(game, lp);
                            game.handle_packet(
                                lp,
                                player_info_add_mode(
                                    SELF_UUID,
                                    SELF_NAME,
                                    mode_id_from_name(info_name),
                                ),
                            )
                            .unwrap();
                            game.handle_packet(lp, position_packet(1, [0.5, 64.0, 0.5]))
                                .unwrap();
                            game.handle_packet(lp, abilities_packet(0x06, 0.05, 0.10))
                                .unwrap();
                            lp.common.pl.player.as_mut().unwrap().velocity =
                                Vec3::new(0.0, -0.1, 0.0);
                            {
                                let remote = game.client.remote.as_mut().unwrap();
                                remote.loaded_sent = true;
                                remote.level_load.finish();
                            }
                            game.client.screen = Screen::Playing;
                            let _ = drain_sent_abilities(game, lp, &mut peer);

                            run_local_tick(game, lp);
                            let sent = drain_sent_abilities(game, lp, &mut peer);
                            assert_row_core(game, lp, &rows[row_idx], true, Some(&sent));
                            row_idx += 1;
                        }
                    }
                    assert_eq!(row_idx, 48);
                });
            });
        },
    );
}

pub(crate) fn setup_client(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    local_mode: i32,
    previous_mode: Option<i32>,
    pos: [f64; 3],
) -> (ConnReader, sunrise_protocol::connection::ConnWriter) {
    let (peer, writer) = super::super::tests::connect_menu_test(game, lp);
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    {
        let remote = game.client.remote.as_mut().unwrap();
        remote.profile = SELF_UUID;
        remote.profile_name = SELF_NAME.into();
    }
    game.handle_packet(lp, login_packet(83081, local_mode, previous_mode))
        .unwrap();
    install_stone_floor(game, lp);
    game.handle_packet(lp, position_packet(1, pos)).unwrap();
    {
        let remote = game.client.remote.as_mut().unwrap();
        remote.loaded_sent = true;
        remote.level_load.finish();
    }
    game.client.screen = Screen::Playing;
    (peer, writer)
}

/// Event::Reconfiguring then Event::Reconfigured, the state between FinishConfiguration and Login.
pub(crate) fn reconfigure_into_gap(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> impl Sized + use<> {
    use sunrise_client::net::{Event, PhaseChange, ingress};
    use sunrise_client_gameplay::remote::chunks::Received;
    let (tx, rx) = ingress::channel(1024, |_| 1).unwrap();
    tx.send(Event::Reconfiguring(
        Box::new(PhaseChange::dummy_for_test()),
    ))
    .unwrap();
    tx.send(Event::Reconfigured {
        registries: game.client.remote.as_ref().unwrap().registries.clone(),
        datapacks: Default::default(),
        custom_registries: Default::default(),
    })
    .unwrap();
    game.client
        .remote
        .as_mut()
        .unwrap()
        .backlog
        .extend(rx.take_turn().into_iter().map(|receipt| {
            let (event, credit) = receipt.into_parts();
            Received::Event(event, credit)
        }));
    game.poll_remote_events(lp, true).unwrap();
    let remote = game.client.remote.as_ref().unwrap();
    assert!(remote.reconfiguring.is_some() && !remote.logged_in);
    tx
}

/// The server's Login and first teleport after a reconfiguration, the level loaded.
pub(crate) fn log_in_again(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) {
    game.handle_packet(lp, login_packet(83081, 0, None))
        .unwrap();
    install_stone_floor(game, lp);
    game.handle_packet(lp, position_packet(1, [0.5, 64.0, 0.5]))
        .unwrap();
    let remote = game.client.remote.as_mut().unwrap();
    remote.loaded_sent = true;
    remote.level_load.finish();
    game.client.screen = Screen::Playing;
}

/// A new `MultiPlayerGameMode` at Login: a break held into the reconfiguration starts again.
#[test]
#[ignore = "daily"]
fn digging_the_same_block_after_a_reconfiguration_starts_the_break_again() {
    use crate::game::remote::interaction_event_tests::mapping_press_tests::stone_under_the_crosshair;
    use crate::game::remote::passage_cross_tests::sent;
    use sunrise_protocol::packets::play::Serverbound as S;
    let starts = |packets: &[S]| {
        packets
            .iter()
            .any(|p| matches!(p, S::PlayerAction(a) if a.action == 0))
    };
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (mut peer, _writer) = setup_client(game, lp, 0, None, [0.5, 64.0, 0.5]);
            let attack = game.vanilla_key_mapping("key.attack").unwrap();
            stone_under_the_crosshair(game, lp);
            let _ = sent(&mut peer);
            attack
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            game.remote_handle_input(lp);
            assert!(starts(&sent(&mut peer)), "the first dig starts the break");
            let _gap = reconfigure_into_gap(game, lp);
            log_in_again(game, lp);
            stone_under_the_crosshair(game, lp);
            attack
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            game.remote_handle_input(lp);
            assert!(
                starts(&sent(&mut peer)),
                "a new game mode digs the same block from the start"
            );
        });
    });
}

/// A new `LocalPlayer` at Login: no item cooldown and no hurt flash carry over.
#[test]
#[ignore = "daily"]
fn a_login_after_a_reconfiguration_keeps_no_cooldown_or_hurt_flash() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_peer, _writer) = setup_client(game, lp, 0, None, [0.5, 64.0, 0.5]);
            let health = |health| {
                C::SetHealth(play::SetHealth {
                    health,
                    food: 20,
                    saturation: 5.0,
                })
            };
            game.handle_packet(lp, health(20.0)).unwrap();
            lp.common
                .pl
                .cooldowns
                .add("minecraft:ender_pearl".into(), 100);
            assert!(
                lp.common
                    .pl
                    .cooldowns
                    .is_on_cooldown("minecraft:ender_pearl")
            );
            lp.common
                .pl
                .stats
                .add("minecraft:custom", "minecraft:jump", 3);
            assert!(!lp.common.pl.stats.values.is_empty());
            let _gap = reconfigure_into_gap(game, lp);
            log_in_again(game, lp);
            assert!(lp.common.pl.stats.values.is_empty());
            game.handle_packet(lp, health(10.0)).unwrap();
            assert!(
                !lp.common
                    .pl
                    .cooldowns
                    .is_on_cooldown("minecraft:ender_pearl")
            );
            let hurt = &lp.common.pl.player.as_ref().unwrap().health.hurt;
            assert_eq!((hurt.cooldown, hurt.hurt_time), (0, 0));
        });
    });
}
