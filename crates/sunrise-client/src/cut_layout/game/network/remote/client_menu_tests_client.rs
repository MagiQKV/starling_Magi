use super::*;

fn open_loom(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> mod_api::MenuRef {
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::packets::play::{Clientbound, OpenScreen};

    let loom = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:menu")
        .unwrap()
        .id("minecraft:loom")
        .unwrap();
    game.handle_packet(
        lp,
        Clientbound::OpenScreen(OpenScreen {
            container: 5,
            menu: loom,
            title: Tag::String("Loom".into()),
        }),
    )
    .unwrap();
    game.player_container_menu(lp, game.local_player().unwrap())
        .unwrap()
}

/// `MenuRef::close` and `click_button` go through the screen's own close
/// and the button packet, and refuse a menu that is not open or stale.
#[test]
#[ignore = "daily"]
fn client_menu_close_and_button_click_reach_the_server() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_gameplay_common::game::Screen;
    use sunrise_protocol::packets::play::{self, Clientbound as C};

    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (mut reader, _writer) = connect_menu_test(game, lp);
            spawn_menu_test(game, lp);
            let sent = |reader: &mut sunrise_protocol::connection::ConnReader| {
                (0..32).find_map(|_| {
                    let (id, body) = reader.recv().ok()?;
                    match play::Serverbound::decode(id, &body).unwrap() {
                        p @ (play::Serverbound::ContainerClose(_)
                        | play::Serverbound::ContainerButtonClick(_)) => Some(p),
                        _ => None,
                    }
                })
            };
            // The inventory menu while playing: no screen to close, no buttons.
            let inventory = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_eq!(game.client.screen, Screen::Playing);
            assert!(
                !inventory.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            assert!(!inventory.click_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0
            ));
            let menu = open_loom(game, lp);
            assert_eq!(game.client.screen, Screen::Inventory);
            // The old inventory handle is stale now that the loom replaced it.
            assert!(
                !inventory.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            assert!(!inventory.click_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0
            ));
            assert_eq!(game.client.screen, Screen::Inventory);
            assert!(menu.click_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                3
            ));
            let Some(play::Serverbound::ContainerButtonClick(click)) = sent(&mut reader) else {
                panic!("expected the button click, not a refused request");
            };
            assert_eq!((click.container, click.button), (5, 3));
            assert!(
                menu.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            assert_eq!(game.client.screen, Screen::Playing);
            let Some(play::Serverbound::ContainerClose(close)) = sent(&mut reader) else {
                panic!("expected the close");
            };
            assert_eq!(close.container, 5);
            assert!(game.client.remote.as_ref().unwrap().menu.as_ref().is_none());
            // Closed: the handle is stale and nothing more is sent.
            assert!(
                !menu.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            assert!(!menu.click_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                3
            ));
            // A server-side close leaves a reopened menu's old handle stale too.
            let first = open_loom(game, lp);
            game.handle_packet(lp, C::ContainerClose(play::ContainerClose { container: 5 }))
                .unwrap();
            let second = open_loom(game, lp);
            assert!(
                !first.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            assert!(!first.click_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                3
            ));
            assert!(
                second.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
            );
            reader
                .set_read_timeout(Some(std::time::Duration::from_millis(20)))
                .unwrap();
            let Some(play::Serverbound::ContainerClose(close)) = sent(&mut reader) else {
                panic!("expected the second close");
            };
            assert_eq!(close.container, 5);
            assert!(sent(&mut reader).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_menu_close_follows_payload_on_commit_and_keeps_menu_on_abort() {
    use crate::game::remote::tests::play_bundle_tests::{SERVER_ONLY, connect_probe, with_probe};
    use mod_api::{ClientHost, PayloadAccepted, PayloadBytes, PayloadId};
    use std::time::Duration;
    use sunrise_gameplay_common::game::{Screen, transactions::TransactionsGameExt as _};
    use sunrise_protocol::packets::play::{self, Serverbound as S};

    with_probe(|game, _| {
        game.with_here(|game, lp| {
            let (local, mut reader, _writer) = connect_probe(game, lp);
            // The fixture installs the player without polling the session's Joined event.
            game.client.remote.as_mut().unwrap().joined = true;
            let menu = open_loom(game, lp);
            let channel = PayloadId(SERVER_ONLY.into());
            let assert_open =
                |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                 lp: &sunrise_client_gameplay::game::ClientTurn| {
                    assert_eq!(game.client.screen, Screen::Inventory);
                    assert_eq!(
                        game.player_container_menu(lp, game.local_player().unwrap()),
                        Some(menu)
                    );
                };

            reader
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            for (commit, byte) in [(false, 1), (true, 2)] {
                game.storage_scope(lp, |game, lp, _| {
                    let host: &mut dyn ClientHost =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(
                        host.send_payload_to_server(&channel, PayloadBytes(vec![byte])),
                        Ok(PayloadAccepted::Queued)
                    );
                    assert!(menu.close(host));
                    assert_open(game, lp);
                    assert!(reader.recv().unwrap_err().is_timed_out());
                    ((), commit)
                });
                if !commit {
                    assert_open(game, lp);
                    assert!(reader.recv().unwrap_err().is_timed_out());
                }
            }
            assert_eq!(game.client.screen, Screen::Playing);
            assert!(game.client.remote.as_ref().unwrap().menu.as_ref().is_none());
            reader
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut recv = || {
                let (id, body) = reader.recv().unwrap();
                S::decode_with_payload_codecs(id, &body, &local.codecs).unwrap()
            };
            let S::CustomPayload(payload) = recv() else {
                panic!("the committed payload must precede the close packet");
            };
            assert_eq!(payload.channel, SERVER_ONLY);
            assert_eq!(payload.data, [2]);
            assert_eq!(
                recv(),
                S::ContainerClose(play::ContainerClose { container: 5 })
            );

            let old = open_loom(game, lp);
            let replacement = game.storage_scope(lp, |game, lp, _| {
                assert!(
                    old.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                );
                // A new opening can reuse the numeric window but not the handle's generation.
                let replacement = open_loom(game, lp);
                assert_ne!(old, replacement);
                (replacement, true)
            });
            assert_eq!(game.client.screen, Screen::Inventory);
            assert_eq!(
                game.player_container_menu(lp, game.local_player().unwrap()),
                Some(replacement)
            );
            reader
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            assert!(reader.recv().unwrap_err().is_timed_out());
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_menu_reads_follow_packets_and_lifetimes() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_client::level_loading::Reason;
    use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
    use sunrise_core::nbt::Tag;
    use sunrise_gameplay_common::game::Screen;
    use sunrise_protocol::{
        buf::Reader,
        connection::Pipe,
        item::{Component, Stack, component},
        packets::play::{self, Clientbound as C},
    };

    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (mut reader, _writer) = connect_menu_test(game, lp);
            assert!(
                game.local_player()
                    .and_then(|player| game.player_container_menu(lp, player))
                    .is_none()
            );
            let spawn = spawn_menu_test(game, lp);
            let menu = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_eq!(game.menu_slot_count(lp, menu), Some(46));
            assert_eq!(game.menu_slot(lp, menu, 46), None);
            assert_eq!(game.menu_slot(lp, menu, 36), Some(None));
            let stone = Some(Stack::new(game.item_id("minecraft:stone"), 3));
            game.handle_packet(
                lp,
                C::SetPlayerInventory(play::SetPlayerInventory {
                    slot: 0,
                    item: stone.clone(),
                }),
            )
            .unwrap();
            assert_eq!(game.menu_slot(lp, menu, 36).unwrap().unwrap().count, 3);
            use mod_api::{DragKind, MenuClick, MouseButton, SwapWith};
            let pickup = |slot| MenuClick::Pickup {
                slot: Some(slot),
                button: MouseButton::Left,
            };
            for invalid in [
                pickup(46),
                pickup(usize::MAX),
                MenuClick::Swap {
                    slot: 36,
                    with: SwapWith::Hotbar(9),
                },
                MenuClick::Clone { slot: 36 },
                MenuClick::Drag {
                    kind: DragKind::Clone,
                    slots: vec![36],
                },
                MenuClick::Drag {
                    kind: DragKind::Split,
                    slots: vec![36, usize::MAX],
                },
            ] {
                assert!(!menu.click(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    &[invalid]
                ));
                assert_eq!(
                    menu.slot(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        36
                    )
                    .unwrap()
                    .unwrap()
                    .count(),
                    3
                );
                assert_eq!(
                    menu.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(None)
                );
            }
            let screen = game.client.screen;
            game.client.screen = Screen::Creative;
            assert!(!menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            game.client.screen = screen;
            game.client.remote.as_mut().unwrap().state_id = 17;

            // MapPostProcessing.SCALE has a stream codec but no persistent codec to hash.
            let mut unhashable = Stack::new(game.item_id("minecraft:filled_map"), 1);
            unhashable
                .added
                .push((component::MAP_POST_PROCESSING, Component::Int(1)));
            let inventory =
                |slot, item| C::SetPlayerInventory(play::SetPlayerInventory { slot, item });
            let packet = inventory(0, Some(unhashable)).encode();
            let mut packet = Reader::new(&packet);
            game.handle_packet(
                lp,
                C::decode(packet.varint().unwrap(), packet.rest()).unwrap(),
            )
            .unwrap();
            game.handle_packet(lp, inventory(1, stone.clone())).unwrap();
            let before = (
                lp.common.pl.inventory[0].clone(),
                lp.common.pl.inventory[1].clone(),
                lp.common.pl.carried.clone(),
            );
            assert!(before.0.as_ref().unwrap().wire_patch().is_some());
            assert!(game.hashed_stack(&before.0).is_err());
            // The second pickup would put the unhashable map on the cursor.
            // Submit both clicks in order, without committing or sending any prediction.
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(37), pickup(36)]
            ));
            assert_eq!(
                (
                    &lp.common.pl.inventory[0],
                    &lp.common.pl.inventory[1],
                    &lp.common.pl.carried
                ),
                (&before.0, &before.1, &before.2)
            );
            for slot in [37, 36] {
                let (id, body) = reader.recv().unwrap();
                let play::Serverbound::ContainerClick(click) =
                    play::Serverbound::decode(id, &body).unwrap()
                else {
                    panic!("expected an unpredicted pickup for slot {slot}");
                };
                assert_eq!(
                    (
                        click.container,
                        click.state,
                        click.slot,
                        click.button,
                        click.input
                    ),
                    (0, 17, slot, 0, 0)
                );
                assert!(click.changed.is_empty());
                assert!(click.carried.is_none());
            }
            reader
                .set_read_timeout(Some(std::time::Duration::from_millis(20)))
                .unwrap();
            assert!(reader.recv().unwrap_err().is_timed_out());
            reader
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            game.handle_packet(lp, inventory(0, stone.clone())).unwrap();
            game.handle_packet(lp, inventory(1, None)).unwrap();

            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            let (id, body) = reader.recv().unwrap();
            let play::Serverbound::ContainerClick(sent) =
                play::Serverbound::decode(id, &body).unwrap()
            else {
                panic!("expected the first valid click, not a refused request");
            };
            assert_eq!(
                (
                    sent.container,
                    sent.state,
                    sent.slot,
                    sent.button,
                    sent.input
                ),
                (0, 17, 36, 0, 0)
            );
            assert_eq!(sent.changed.len(), 1);
            assert_eq!(sent.changed[0].0, 36);
            assert!(sent.changed[0].1.is_none());
            assert_eq!(sent.carried.unwrap().count, 3);
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    36
                ),
                Some(None)
            );
            assert_eq!(
                menu.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
                .unwrap()
                .count(),
                3
            );
            assert!(!menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36), pickup(usize::MAX),]
            ));
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    36
                ),
                Some(None)
            );
            assert_eq!(
                menu.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
                .unwrap()
                .count(),
                3
            );
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[MenuClick::Drag {
                    kind: DragKind::Split,
                    slots: vec![37]
                },]
            ));
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    37
                )
                .unwrap()
                .unwrap()
                .count(),
                3
            );
            assert_eq!(
                menu.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(None)
            );
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(37)]
            ));
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            assert_eq!(
                menu.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(None)
            );
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    36
                )
                .unwrap()
                .unwrap()
                .count(),
                3
            );
            game.handle_packet(
                lp,
                C::SetPlayerInventory(play::SetPlayerInventory {
                    slot: 0,
                    item: Some(Stack::new(game.item_id("minecraft:stone"), 2)),
                }),
            )
            .unwrap();
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    36
                )
                .unwrap()
                .unwrap()
                .count(),
                2
            );
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[MenuClick::QuickMove { slot: 36 }]
            ));
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    36
                ),
                Some(None)
            );
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    9
                )
                .unwrap()
                .unwrap()
                .count(),
                2
            );
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[MenuClick::Swap {
                    slot: 9,
                    with: SwapWith::Hotbar(1)
                }]
            ));
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    9
                ),
                Some(None)
            );
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    37
                )
                .unwrap()
                .unwrap()
                .count(),
                2
            );
            assert!(menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[MenuClick::Throw {
                    slot: 37,
                    whole_stack: true
                }]
            ));
            assert_eq!(
                menu.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    37
                ),
                Some(None)
            );
            game.handle_packet(
                lp,
                C::SetCursorItem(play::SetCursorItem {
                    item: stone.clone(),
                }),
            )
            .unwrap();
            assert_eq!(game.menu_carried(lp, menu).unwrap().unwrap().count, 3);
            let crafting_id = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:crafting")
                .unwrap();
            let open = || {
                C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: crafting_id,
                    title: Tag::String("Crafting".into()),
                })
            };
            game.handle_packet(lp, open()).unwrap();
            assert_eq!(game.menu_slot_count(lp, menu), None);
            assert!(!menu.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            let crafting = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_eq!(game.menu_slot_count(lp, crafting), Some(46));
            game.handle_packet(
                lp,
                C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 7,
                    state: 0,
                    slot: 1,
                    item: stone.clone(),
                }),
            )
            .unwrap();
            assert_eq!(game.menu_slot(lp, crafting, 1).unwrap().unwrap().count, 3);
            game.handle_packet(
                lp,
                C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 7,
                    state: 0,
                    slot: 0,
                    item: stone,
                }),
            )
            .unwrap();
            assert_eq!(game.menu_slot(lp, crafting, 0).unwrap().unwrap().count, 3);
            game.handle_packet(lp, open()).unwrap();
            assert_eq!(game.menu_slot_count(lp, crafting), None);
            assert!(!crafting.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(1)]
            ));
            let crafting = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            game.handle_packet(
                lp,
                C::Respawn(play::Respawn {
                    spawn: spawn.clone(),
                    keep: 0,
                }),
            )
            .unwrap();
            assert_eq!(game.menu_slot_count(lp, crafting), None);
            assert!(!crafting.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(1)]
            ));
            let inventory = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_ne!(inventory, menu);
            let chest_id = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            game.handle_packet(
                lp,
                C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: chest_id,
                    title: Tag::String("Chest".into()),
                }),
            )
            .unwrap();
            let chest = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_eq!(game.menu_slot_count(lp, chest), Some(63));
            let stone = Some(Stack::new(game.item_id("minecraft:stone"), 4));
            game.handle_packet(
                lp,
                C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 7,
                    state: 0,
                    slot: 2,
                    item: stone,
                }),
            )
            .unwrap();
            assert_eq!(game.menu_slot(lp, chest, 2).unwrap().unwrap().count, 4);
            assert_eq!(game.menu_slot(lp, chest, 3), Some(None));
            game.handle_packet(lp, C::SetCursorItem(play::SetCursorItem { item: None }))
                .unwrap();
            assert!(chest.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(2)]
            ));
            assert_eq!(
                chest.slot(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    2
                ),
                Some(None)
            );
            assert_eq!(
                chest
                    .carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                    .unwrap()
                    .count(),
                4
            );
            assert!(chest.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(2)]
            ));
            assert_eq!(
                chest
                    .slot(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        },
                        2
                    )
                    .unwrap()
                    .unwrap()
                    .count(),
                4
            );
            assert_eq!(
                chest.carried(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(None)
            );
            for expected in [
                (0, 17, -999, 0, 5),
                (0, 17, 37, 1, 5),
                (0, 17, -999, 2, 5),
                (0, 17, 37, 0, 0),
                (0, 17, 36, 0, 0),
                (0, 17, 36, 0, 1),
                (0, 17, 9, 1, 2),
                (0, 17, 37, 1, 4),
                (7, 0, 2, 0, 0),
                (7, 0, 2, 0, 0),
            ] {
                let sent = (0..32)
                    .find_map(|_| {
                        let (id, body) = reader.recv().unwrap();
                        match play::Serverbound::decode(id, &body).unwrap() {
                            play::Serverbound::ContainerClick(sent) => Some(sent),
                            _ => None,
                        }
                    })
                    .expect("expected click packet");
                assert_eq!(
                    (
                        sent.container,
                        sent.state,
                        sent.slot,
                        sent.button,
                        sent.input
                    ),
                    expected
                );
                if expected == (0, 17, -999, 2, 5) {
                    assert!(sent.carried.is_none());
                    assert_eq!(sent.changed.len(), 1);
                    assert_eq!(sent.changed[0].0, 37);
                    assert_eq!(sent.changed[0].1.as_ref().unwrap().count, 3);
                }
            }
            reader
                .set_read_timeout(Some(std::time::Duration::from_millis(20)))
                .unwrap();
            assert!(reader.recv().unwrap_err().is_timed_out());
            game.client
                .remote
                .as_mut()
                .unwrap()
                .menu
                .set(Some((7, "minecraft:unknown".into())));
            assert!(
                game.local_player()
                    .and_then(|player| game.player_container_menu(lp, player))
                    .is_none()
            );
            assert_eq!(game.menu_slot_count(lp, inventory), None);
            assert_eq!(game.menu_slot_count(lp, chest), None);
            game.client.remote.as_mut().unwrap().menu.set(None);
            let before_replacement = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            let mut other = spawn;
            other.dimension = "test:other_overworld".into();
            game.enter_remote_dimension(lp, &other, RemoteDimensionEntry::Respawn, Reason::Other);
            assert_eq!(game.menu_slot_count(lp, before_replacement), None);
            assert!(!before_replacement.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            let before_logout = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            game.client_logging_out(lp);
            assert_eq!(game.menu_slot_count(lp, before_logout), None);
            assert!(!before_logout.click(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                &[pickup(36)]
            ));
            assert!(
                game.local_player()
                    .and_then(|player| game.player_container_menu(lp, player))
                    .is_none()
            );
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "MenuReadTest").unwrap();
            game.enter_remote_dimension(lp, &other, RemoteDimensionEntry::Login, Reason::Other);
            let remote = game.client.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            remote.profile = 42;
            let reconnected = game
                .local_player()
                .and_then(|player| game.player_container_menu(lp, player))
                .unwrap();
            assert_eq!(game.menu_slot_count(lp, before_logout), None);
            assert_eq!(game.menu_slot_count(lp, reconnected), Some(46));
            assert_ne!(reconnected, before_logout);
        });
    });
}

use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

/// Open server menu `menu` as window `container` by packet, with no clicked block tracked, and
/// return the local player's `MenuRef` for it.
fn open_menu_by_packet(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    container: i32,
    menu: &str,
) -> mod_api::MenuRef {
    use mod_api::ClientHost;
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    let id = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:menu")
        .unwrap()
        .id(menu)
        .unwrap();
    game.handle_packet(
        lp,
        C::OpenScreen(play::OpenScreen {
            container,
            menu: id,
            title: Tag::String(menu.into()),
        }),
    )
    .unwrap();
    let host: &dyn ClientHost =
        &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp };
    host.local_player().unwrap().container_menu(host).unwrap()
}

/// A crafter's client slot rules follow vanilla `CrafterMenu`'s whole layout: nine
/// `CrafterSlot`s (a disabled one refuses placement, `CrafterSlot.mayPlace`), the inventory, then
/// the `NonInteractiveResultSlot` at 45, which neither takes nor gives.
#[test]
#[ignore = "daily"]
fn client_crafter_slot_rules_use_the_crafter_layout() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    use sunrise_protocol::packets::play::{self, Clientbound as C};

    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_reader, _writer) = connect_menu_test(game, lp);
            spawn_menu_test(game, lp);
            let crafter = open_menu_by_packet(game, lp, 5, "minecraft:crafter_3x3");
            game.handle_packet(
                lp,
                C::ContainerSetData(play::ContainerSetData {
                    container: 5,
                    id: 0,
                    value: 1,
                }),
            )
            .unwrap();
            let stone = sunrise_items::items::ItemStack::new("minecraft:stone", 1)
                .try_into_api()
                .unwrap();
            assert_eq!(
                crafter.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    0,
                    &stone
                ),
                Some(0)
            );
            assert_eq!(
                crafter.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    1,
                    &stone
                ),
                Some(64)
            );
            assert_eq!(
                crafter.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    9,
                    &stone
                ),
                Some(64)
            );
            assert_eq!(
                crafter.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    45,
                    &stone
                ),
                Some(0)
            );
            assert_eq!(
                crafter.slot_gives(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    45
                ),
                Some(false)
            );
            assert_eq!(
                crafter.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    46,
                    &stone
                ),
                None
            );
        });
    });
}

/// A shulker box window opened by packet with no clicked block tracked still answers with
/// `ShulkerBoxSlot.mayPlace`: no shulker box goes inside, other items do.
#[test]
#[ignore = "daily"]
fn client_packet_opened_shulker_box_refuses_shulker_boxes() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;

    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_reader, _writer) = connect_menu_test(game, lp);
            spawn_menu_test(game, lp);
            let shulker = open_menu_by_packet(game, lp, 6, "minecraft:shulker_box");
            let api = |item| {
                sunrise_items::items::ItemStack::new(item, 1)
                    .try_into_api()
                    .unwrap()
            };
            assert_eq!(
                shulker.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    0,
                    &api("minecraft:shulker_box")
                ),
                Some(0)
            );
            assert_eq!(
                shulker.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    26,
                    &api("minecraft:red_shulker_box")
                ),
                Some(0)
            );
            assert_eq!(
                shulker.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    0,
                    &api("minecraft:stone")
                ),
                Some(64)
            );
            // The player's inventory slots in it take a shulker box.
            assert_eq!(
                shulker.slot_holds(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp: &*lp },
                    27,
                    &api("minecraft:shulker_box")
                ),
                Some(1)
            );
        });
    });
}
