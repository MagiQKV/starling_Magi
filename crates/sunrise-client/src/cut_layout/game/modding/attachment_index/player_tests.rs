use mod_api::AttachmentHolder;
use mod_api::{AttachmentAccess, ServerHost};
use std::sync::Arc;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay_common::game::Dim;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};

const VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "activation",
    name: "value",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n, _| Ok(Some(Compound::from([("n".into(), Tag::Int(*n))]))),
        decode: |data, _| match data.get_str("n") {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: true,
    sync_codec: None,
};

fn snapshot(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    dim: Dim,
) -> Arc<sunrise_mod_runtime::attachments::index::AttachmentSnapshot<AttachmentHolder>> {
    game.attachment_indexes[&dim]
        .lock()
        .unwrap()
        .snapshot(&("activation".into(), "value".into()))
}

#[test]
#[ignore = "daily"]
fn saved_placement_respawn_removal_and_reconnect_publish_player_rows() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.server
                .session
                .install_fixture_root(lp.lv.save.0.root.clone());
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let guests = &mut game.server.lan.as_mut().unwrap().hub.guests;
            VALUE
                .set(
                    game.server
                        .players
                        .attachments_mut(guests[0].player)
                        .unwrap(),
                    Holder::Level,
                    31,
                )
                .unwrap();
            let (record, attachments) = game
                .server
                .players
                .record_and_attachments(guests[0].player)
                .unwrap();
            sunrise_sim::lan::playerdata::save(
                &guests[0],
                record.view(),
                record.body_view(),
                record.progress_view(attachments),
                record.mode_view(),
                &game.server.session.fixture_root_path(),
                &Default::default(),
            );
            guests.update_all(|g| g.placed = false);
            game.lan_guest_joined(lp, 12, [0.5, 64.0, 0.5], None);
            game.lan_guest_joined(lp, 13, [0.5, 64.0, 0.5], None);
            let before = snapshot(game, Dim::Overworld);
            assert_eq!(before.len(), 1);
            assert_eq!(before[0].entry.read(&VALUE), Ok(&31));
            assert!(
                !game
                    .server
                    .players
                    .attachments(game.server.lan.as_ref().unwrap().hub.guests[1].player)
                    .unwrap()
                    .has_index_binding()
            );
            let first = game
                .server
                .players
                .attachments(game.server.lan.as_ref().unwrap().hub.guests[0].player)
                .unwrap()
                .registration()
                .unwrap();
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .body_parts()
                .death
                .dead = true;
            game.guest_respawn(lp, 12);
            let current = game
                .server
                .players
                .attachments(game.server.lan.as_ref().unwrap().hub.guests[0].player)
                .unwrap()
                .registration()
                .unwrap();
            assert!(!first.same_registration(&current));
            assert!(!first.unregister());
            assert_eq!(
                snapshot(game, Dim::Overworld)[0].entry.read(&VALUE),
                Ok(&31)
            );
            let removed = {
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove(0, &mut server.players)
            };
            assert!(snapshot(game, Dim::Overworld).is_empty());
            // Reuse the UUID, with a new connection and runtime identity, while the old record survives.
            let mut replacement = {
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove(0, &mut server.players)
            };
            replacement.uuid = removed.uuid;
            replacement.conn = 99;
            replacement.entity_id = 199;
            replacement.placed = false;
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(replacement, &mut server.players);
            game.lan_guest_joined(lp, 99, [0.5, 64.0, 0.5], None);
            if let Some(map) = game.server.players.attachments_mut(removed.player) {
                map.retire();
            }
            assert!(!current.unregister());
            let fresh = snapshot(game, Dim::Overworld);
            assert_eq!(fresh.len(), 1);
            assert_ne!(fresh[0].holder, before[0].holder);
            let AttachmentHolder::Player(player) = fresh[0].holder else {
                panic!("not a player")
            };
            assert_eq!(player, game.player(lp, 12).unwrap());
            assert_eq!(before[0].entry.read(&VALUE), Ok(&31));
        });
    });
}

#[test]
#[ignore = "daily"]
fn first_stores_bind_once_and_guest_turns_preserve_the_registration() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            VALUE.set(host, Holder::Player(12), 7).unwrap();
            let first = game
                .server
                .players
                .attachments(game.server.lan.as_ref().unwrap().hub.guests[0].player)
                .unwrap()
                .registration()
                .unwrap();
            let before = snapshot(game, Dim::Overworld);
            game.as_player(lp, 12, |game, lp| {
                let host: &mut dyn ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                VALUE.set(host, Holder::Player(12), 8).unwrap();
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .player;
                assert!(
                    game.server
                        .players
                        .attachments(key)
                        .unwrap()
                        .registration()
                        .unwrap()
                        .same_registration(&first)
                );
            })
            .unwrap();
            game.as_player(lp, 13, |game, lp| {
                let host: &mut dyn ServerHost =
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                VALUE.set(host, Holder::Player(13), 9).unwrap();
            })
            .unwrap();
            let current = game
                .server
                .players
                .attachments(game.server.lan.as_ref().unwrap().hub.guests[0].player)
                .unwrap()
                .registration()
                .unwrap();
            assert!(first.same_registration(&current));
            assert_eq!(snapshot(game, Dim::Overworld).len(), 2);
            assert_eq!(before[0].entry.read(&VALUE), Ok(&7));
        });
    });
}

#[test]
#[ignore = "daily"]
fn travel_moves_rows_before_guest_callbacks_and_keeps_captured_values() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            VALUE.set(host, Holder::Player(12), 17).unwrap();
            let before = snapshot(game, Dim::Overworld);
            let first = game
                .server
                .players
                .attachments(game.server.lan.as_ref().unwrap().hub.guests[0].player)
                .unwrap()
                .registration()
                .unwrap();
            game.start_server_trip(lp, 12, Dim::Nether, None);
            assert!(snapshot(game, Dim::Overworld).is_empty());
            let nether = snapshot(game, Dim::Nether);
            assert_eq!(nether.len(), 1);
            assert_eq!(nether[0].entry.read(&VALUE), Ok(&17));
            assert_eq!(before[0].entry.read(&VALUE), Ok(&17));
            assert!(!first.unregister());
            let AttachmentHolder::Player(player) = nether[0].holder else {
                panic!("not a player")
            };
            assert_eq!(player, game.player(lp, 12).unwrap());
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            VALUE.set(host, Holder::Player(12), 18).unwrap();
            assert!(snapshot(game, Dim::Overworld).is_empty());
            assert_eq!(snapshot(game, Dim::Nether)[0].entry.read(&VALUE), Ok(&18));
            assert_eq!(nether[0].entry.read(&VALUE), Ok(&17));
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .remove_where(&mut game.server.players, |_| false);
            assert!(snapshot(game, Dim::Nether).is_empty());
            assert!(
                game.attachment_slot(lp, Holder::Player(12), AttachmentAccess::Store)
                    .is_err()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn queued_level_teleport_moves_the_player_row_and_later_writes_stay_in_the_destination() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            VALUE.set(host, Holder::Player(12), 21).unwrap();
            let before = snapshot(game, Dim::Overworld);
            let tp = game.test_level_teleport(
                lp,
                12,
                Dim::Nether,
                [8.5, 70.0, 8.5],
                None,
                sunrise_gameplay::teleport_transition::TeleportMotion::Stop,
                None,
            );
            game.server.level_teleports.push(tp);
            game.run_level_teleports(lp);
            assert!(snapshot(game, Dim::Overworld).is_empty());
            let nether = snapshot(game, Dim::Nether);
            assert_eq!(nether.len(), 1);
            assert_eq!(nether[0].entry.read(&VALUE), Ok(&21));
            let AttachmentHolder::Player(player) = nether[0].holder else {
                panic!("not a player")
            };
            assert_eq!(player, game.player(lp, 12).unwrap());
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            VALUE.set(host, Holder::Player(12), 22).unwrap();
            assert!(snapshot(game, Dim::Overworld).is_empty());
            assert_eq!(snapshot(game, Dim::Nether)[0].entry.read(&VALUE), Ok(&22));
            assert_eq!(before[0].entry.read(&VALUE), Ok(&21));
        });
    });
}

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
