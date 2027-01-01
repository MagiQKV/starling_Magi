use mod_api::{AttachmentAccess, AttachmentHolder, Host, PlayerRef, ServerHost};
use std::sync::{Arc, Mutex};
use sunrise_core::nbt::{Compound, Tag};
use sunrise_gameplay_common::game::SideGame as _;
use sunrise_items::items::ItemStack;
use sunrise_mod_runtime::attachments::{
    AttachmentCodec, AttachmentError, AttachmentType, Holder, index::AttachmentIndex,
};
use {
    sunrise_gameplay::game::native_guest_turn_tests::{add_fixture_guest, place_host, with_guests},
    sunrise_gameplay_common::game::Dim,
};

const VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "player_test",
    name: "value",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |value, _| Ok(Some(Compound::from([("n".into(), Tag::Int(*value))]))),
        decode: |data, _| match data.get_str("n") {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: true,
    sync_codec: None,
};
const OTHER: AttachmentType<i32> = AttachmentType {
    name: "other",
    ..VALUE
};

fn rows(index: &Arc<Mutex<AttachmentIndex<AttachmentHolder>>>, name: &str) -> Vec<(u128, i32)> {
    let snapshot = index
        .lock()
        .unwrap()
        .snapshot(&("player_test".into(), name.into()));
    let mut values: Vec<_> = snapshot
        .iter()
        .map(|row| {
            let AttachmentHolder::Player(player) = row.holder else {
                panic!("not a player")
            };
            let ty = if name == "value" { &VALUE } else { &OTHER };
            (player.uuid(), *row.entry.read(ty).unwrap())
        })
        .collect();
    values.sort_unstable();
    values
}

fn write_player_storage(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    player: PlayerRef,
    count: u32,
) {
    let host: &dyn Host = &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
    let stack = host
        .item_from_snbt(&format!(r#"{{id:"minecraft:stone",count:{count}}}"#))
        .unwrap();
    player
        .set_inventory_slot(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            0,
            Some(stack.clone()),
        )
        .unwrap();
    player
        .set_ender_chest_slot(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            0,
            Some(stack),
        )
        .unwrap();
    player
        .set_persistent_data_key(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            &"value".into(),
            Some(&Tag::Int(count as i32)),
        )
        .unwrap();
}

fn assert_player_storage(
    saved: Option<&Tag>,
    inventory: &[Option<ItemStack>],
    ender: &[Option<ItemStack>],
    count: u32,
) {
    let value = saved
        .and_then(|saved| saved.get("NeoForgeData"))
        .and_then(|data| data.get("value"));
    assert_eq!(value, Some(&Tag::Int(count as i32)));
    for slots in [inventory, ender] {
        let stack = slots[0].as_ref().unwrap();
        assert_eq!(stack.item.as_ref(), "minecraft:stone");
        assert_eq!(stack.count, count);
    }
}

#[test]
#[ignore = "daily"]
fn abort_restores_fake_players_with_the_same_uuid_in_different_levels() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let overworld = game.level(lp, "minecraft:overworld").unwrap();
            let outside = game.fake_player(lp, overworld, 99, "test").unwrap();
            assert!(
                (lp.common.lv.dim() != Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok())
                .is_some()
            );
            let nether = game.level(lp, "minecraft:the_nether").unwrap();
            let inside = game.fake_player(lp, nether, 99, "test").unwrap();
            assert_ne!(outside, inside);
            write_player_storage(game, lp, outside, 3);
            write_player_storage(game, lp, inside, 5);

            let result: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                write_player_storage(game, lp, outside, 7);
                write_player_storage(game, lp, inside, 11);
                Err(())
            });
            assert_eq!(result, Err(()));
            let guests = &game.server.lan.as_ref().unwrap().hub.guests;
            for (player, count) in [(outside, 3), (inside, 5)] {
                let id = player.body(&game.at_ref(lp)).unwrap().id().get();
                let guest = &guests[guests.identity_index(99, id).unwrap()];
                let record = game.server.players.get(guest.player).unwrap();
                assert_player_storage(
                    record.server.data.persistent.as_ref(),
                    &record.common.inventory,
                    &record.server.ender_items,
                    count,
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn abort_restores_player_inventory_and_data_after_the_acting_player_dies() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let player = game.player(lp, 12).unwrap();
            write_player_storage(game, lp, player, 13);
            game.as_player(lp, 12, |game, lp| {
                let result: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                    write_player_storage(game, lp, player, 17);
                    // Health itself is not a journaled write in this case.
                    lp.common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .set_health(0.0, false)
                        .unwrap();
                    Err(())
                });
                assert_eq!(result, Err(()));
                assert!(game.native_live_acting_body(lp).is_none());
                assert_player_storage(
                    lp.pl.data.persistent.as_ref(),
                    &lp.common.pl.inventory,
                    game.test_ender_items(lp),
                    13,
                );
            })
            .unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn abort_restores_the_suspended_guest_without_touching_the_inner_guest() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let outer = game.player(lp, 12).unwrap();
            let inner = game.player(lp, 13).unwrap();
            write_player_storage(game, lp, outer, 19);
            write_player_storage(game, lp, inner, 23);
            game.as_player(lp, 12, |game, lp| {
                game.open_storage_transaction(lp);
                write_player_storage(game, lp, outer, 29);
                game.as_player(lp, 13, |game, lp| {
                    assert_eq!(game.test_lan_guest_swaps(), [12, 13]);
                    game.close_storage_transaction(lp, false);
                    assert_player_storage(
                        lp.pl.data.persistent.as_ref(),
                        &lp.common.pl.inventory,
                        game.test_ender_items(lp),
                        23,
                    );
                })
                .unwrap();
                assert_player_storage(
                    lp.pl.data.persistent.as_ref(),
                    &lp.common.pl.inventory,
                    game.test_ender_items(lp),
                    19,
                );
            })
            .unwrap();
        });
    });
}

/// The storage of the player each of `owners` names, wherever it is now: in the game for the
/// guest in place, in its own row for every other guest, the host's in the row of the guest in place.
fn assert_everyone_has_their_own(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    in_place: Option<u32>,
    counts: &[(Option<u32>, u32)],
) {
    let guests = &game.server.lan.as_ref().unwrap().hub.guests;
    for &(player, count) in counts {
        let holder = match player {
            Some(conn) if Some(conn) == in_place => None,
            Some(conn) => Some(conn),
            None => in_place,
        };
        match holder {
            None => assert_player_storage(
                lp.pl.data.persistent.as_ref(),
                &lp.common.pl.inventory,
                game.test_ender_items(lp),
                count,
            ),
            Some(conn) => {
                let guest = &guests[guests.connection_index(conn).unwrap()];
                let record = if player.is_none() {
                    game.server.players.console().unwrap()
                } else {
                    game.server.players.get(guest.player).unwrap()
                };
                let extra = if player.is_none() {
                    lp.pl.data.persistent.as_ref()
                } else {
                    record.server.data.persistent.as_ref()
                };
                assert_player_storage(
                    extra,
                    &record.common.inventory,
                    &record.server.ender_items,
                    count,
                );
            }
        }
    }
}

#[test]
#[ignore = "daily"]
fn abort_in_three_nested_turns_gives_every_player_exactly_their_own() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.server.serving =
                Some(sunrise_gameplay::game::server_side::integrated::Serving::fixture(0));
            place_host(game, lp);
            add_fixture_guest(game, 14);
            let host = game.player(lp, 99).unwrap();
            let [a, b, c] = [12, 13, 14].map(|conn| game.player(lp, conn).unwrap());
            for (player, count) in [(host, 3), (a, 19), (b, 23), (c, 31)] {
                write_player_storage(game, lp, player, count);
            }
            let before = [(None, 3), (Some(12), 19), (Some(13), 23), (Some(14), 31)];
            assert_everyone_has_their_own(game, lp, None, &before);
            game.open_storage_transaction(lp);
            write_player_storage(game, lp, host, 5);
            game.as_player(lp, 12, |game, lp| {
                write_player_storage(game, lp, a, 29);
                game.as_player(lp, 13, |game, lp| {
                    write_player_storage(game, lp, b, 37);
                    game.as_player(lp, 14, |game, lp| {
                        write_player_storage(game, lp, c, 41);
                        assert_eq!(game.test_lan_guest_swaps(), [12, 13, 14]);
                        game.close_storage_transaction(lp, false);
                        assert_everyone_has_their_own(game, lp, Some(14), &before);
                    })
                    .unwrap();
                    assert_everyone_has_their_own(game, lp, Some(13), &before);
                })
                .unwrap();
                assert_everyone_has_their_own(game, lp, Some(12), &before);
            })
            .unwrap();
            assert_everyone_has_their_own(game, lp, None, &before);
        });
    });
}

#[test]
#[ignore = "daily"]
fn nested_player_turns_preserve_binding_and_rollback_whole_membership() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_all(|g| g.uuid += 100);
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let mut bindings = Vec::new();
            for (conn, uuid, value) in [(12, 112, 7), (13, 113, 8)] {
                let player = game.player(lp, uuid).unwrap();
                let map = game
                    .attachment_map_quiet(lp, Holder::Player(uuid), AttachmentAccess::Existing)
                    .unwrap();
                VALUE.set(map, Holder::Level, value).unwrap();
                if uuid == 112 {
                    OTHER.set(map, Holder::Level, 4).unwrap();
                }
                let storage = game
                    .server
                    .players
                    .attachments_mut(
                        game.server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(conn)
                            .unwrap()
                            .player,
                    )
                    .unwrap();
                bindings.push(storage.bind_index(&index, AttachmentHolder::Player(player)));
            }
            let mut saved = game
                .test_attachment_slot(lp, Holder::Player(112), AttachmentAccess::Existing)
                .unwrap()
                .clone();
            let saved_nbt = saved
                .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                .unwrap();
            let before = index
                .lock()
                .unwrap()
                .snapshot(&("player_test".into(), "value".into()));
            game.open_storage_transaction(lp);
            game.as_player(lp, 12, |game, lp| {
                let host: &mut dyn ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                VALUE.set(host, Holder::Player(112), 9).unwrap();
                OTHER.remove(host, Holder::Player(112)).unwrap();
                game.as_player(lp, 13, |game, lp| {
                    assert!(
                        game.test_attachment_slot(
                            lp,
                            Holder::Player(112),
                            AttachmentAccess::Existing
                        )
                        .is_err()
                    );
                    game.open_storage_transaction(lp);
                    let host: &mut dyn ServerHost =
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                    VALUE.set(host, Holder::Player(113), 88).unwrap();
                    OTHER.set(host, Holder::Player(113), 6).unwrap();
                    game.close_storage_transaction(lp, false);
                    assert_eq!(rows(&index, "value"), [(112, 9), (113, 8)]);
                    assert!(rows(&index, "other").is_empty());
                })
                .unwrap();
                assert_eq!(rows(&index, "value"), [(112, 9), (113, 8)]);
            })
            .unwrap();
            game.close_storage_transaction(lp, false);
            assert_eq!(rows(&index, "value"), [(112, 7), (113, 8)]);
            assert_eq!(rows(&index, "other"), [(112, 4)]);
            assert_eq!(VALUE.get_existing(&mut saved, Holder::Level), Ok(Some(7)));
            assert_eq!(
                saved
                    .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                    .unwrap(),
                saved_nbt
            );
            assert_eq!(before[0].entry.read(&VALUE), Ok(&7));
            for binding in bindings {
                assert!(
                    binding.unregister(),
                    "guest turns and rollback never rebind"
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn retained_player_records_and_save_snapshots_do_not_keep_residency() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_all(|g| g.uuid += 100);
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            for (conn, uuid) in [(12, 112), (13, 113)] {
                let player = game.player(lp, uuid).unwrap();
                let map = game
                    .test_attachment_slot(lp, Holder::Player(uuid), AttachmentAccess::Existing)
                    .unwrap();
                VALUE.set(map, Holder::Level, uuid as i32).unwrap();
                game.server
                    .players
                    .attachments_mut(
                        game.server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .guest(conn)
                            .unwrap()
                            .player,
                    )
                    .unwrap()
                    .bind_index(&index, AttachmentHolder::Player(player));
            }
            let before = index
                .lock()
                .unwrap()
                .snapshot(&("player_test".into(), "value".into()));
            let mut saved = game
                .test_attachment_slot(lp, Holder::Player(112), AttachmentAccess::Existing)
                .unwrap()
                .clone();
            let server = &mut game.server;
            drop(
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove(0, &mut server.players),
            );
            assert_eq!(rows(&index, "value"), [(113, 113)]);
            assert_eq!(VALUE.get_existing(&mut saved, Holder::Level), Ok(Some(112)));
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .remove_where(&mut game.server.players, |_| false);
            assert!(rows(&index, "value").is_empty());
            assert_eq!(before[0].entry.read(&VALUE), Ok(&112));
            assert_eq!(before[1].entry.read(&VALUE), Ok(&113));
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
