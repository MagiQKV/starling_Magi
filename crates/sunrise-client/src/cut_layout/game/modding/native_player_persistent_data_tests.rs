//! Scoped persistent-data reads and key edits against real LAN guests, through player handles.

use mod_api::{Compound, JavaString, PlayerPersistentDataError, PlayerRef, Players, Tag};
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};

fn saved_data<'a>(
    game: &'a sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
) -> Option<&'a Compound> {
    let host = game.server.lan.as_ref().unwrap();
    let record = game.server.players.by_conn(host, conn)?;
    match record
        .server
        .data
        .persistent
        .as_ref()?
        .get("NeoForgeData")?
    {
        Tag::Compound(data) => Some(data),
        _ => None,
    }
}

fn server_players(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<PlayerRef> {
    Players::server_players(&ServerAtRef { g: game, lp })
}

/// A chain of `levels` compounds, each holding the next under `k`.
fn nested(levels: usize) -> Tag {
    let mut tag = Tag::Compound(Compound::new());
    for _ in 1..levels {
        tag = Tag::compound([("k", tag)]);
    }
    tag
}

#[test]
#[ignore = "daily"]
fn persistent_data_is_kept_in_the_players_record() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let players = server_players(game, lp);
            let (a, b) = (players[0], players[1]);
            let key = JavaString::from("husksync:key");
            let other = JavaString::from("husksync:other");
            assert_eq!(b.persistent_data(&ServerAtRef { g: game, lp: &*lp }), None);
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, None)
                .unwrap();
            assert_eq!(saved_data(game, 13), None);

            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&Tag::Int(7)))
                .unwrap();
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &other, Some(&Tag::Int(9)))
                .unwrap();
            let at = ServerAtRef { g: game, lp: &*lp };
            let data = b.persistent_data(&at).unwrap();
            assert_eq!(data.get(&key), Some(&Tag::Int(7)));
            assert!(std::ptr::eq(data, saved_data(game, 13).unwrap()));
            assert_eq!(saved_data(game, 12), None);

            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    b.persistent_data(&ServerAtRef { g: game, lp: &*lp })
                        .unwrap()
                        .get(&other),
                    Some(&Tag::Int(9))
                );
                a.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&Tag::Int(3)))
                    .unwrap();
                b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, None)
                    .unwrap();
                let Some(Tag::Compound(resident)) =
                    lp.pl.data.persistent.as_ref().unwrap().get("NeoForgeData")
                else {
                    panic!("acting player's compound did not reach the save record");
                };
                assert!(std::ptr::eq(
                    a.persistent_data(&ServerAtRef { g: game, lp: &*lp })
                        .unwrap(),
                    resident
                ));
            })
            .unwrap();
            assert_eq!(saved_data(game, 12).unwrap().get(&key), Some(&Tag::Int(3)));
            assert_eq!(
                saved_data(game, 13),
                Some(&Compound::from([(other.clone(), Tag::Int(9))]))
            );
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &other, None)
                .unwrap();
            assert_eq!(saved_data(game, 13), Some(&Compound::new()));
            assert_eq!(
                b.persistent_data(&ServerAtRef { g: game, lp: &*lp }),
                Some(&Compound::new())
            );
        });
    });
}

/// The written entry is two levels below the root, so its last compound may be at 511,
/// but not 512. Dead online players still accept persistent data edits (rolling back on
/// transaction abort and carrying `PlayerPersisted` across respawn); stale and client
/// refusals write nothing.
#[test]
#[ignore = "daily"]
fn each_persistent_data_refusal_has_its_own_name_and_writes_nothing() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            use PlayerPersistentDataError::{InvalidNbt, Stale, TooDeep};
            let b = server_players(game, lp)[1];
            let key = JavaString::from("kept");
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&nested(510)))
                .unwrap();
            assert_eq!(
                b.persistent_data(&ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .get(&key),
                Some(&nested(510))
            );
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&Tag::Byte(1)))
                .unwrap();
            assert_eq!(
                b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&nested(511))),
                Err(TooDeep)
            );
            // NUL costs two modified UTF-8 bytes per UTF-16 unit: 65,536 bytes do not fit.
            let too_long = JavaString(vec![0; 32_768]);
            assert_eq!(
                b.set_persistent_data_key(
                    &mut ServerAt { g: game, lp },
                    &too_long,
                    Some(&Tag::Byte(2))
                ),
                Err(InvalidNbt)
            );
            assert_eq!(
                b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, Some(&Tag::End)),
                Err(InvalidNbt)
            );
            let kept = Compound::from([(key.clone(), Tag::Byte(1))]);
            assert_eq!(
                b.persistent_data(&ServerAtRef { g: game, lp: &*lp }),
                Some(&kept)
            );

            let dead_key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            game.server
                .players
                .get_mut(dead_key)
                .unwrap()
                .body_parts()
                .death
                .dead = true;
            let persisted = JavaString::from("PlayerPersisted");
            let persisted_value = Tag::compound([("dead_edit", Tag::Int(42))]);
            let _: Result<(), ()> = game.storage_transaction(lp, |host, lp, _| {
                b.set_persistent_data_key(&mut ServerAt { g: host, lp }, &key, None)
                    .unwrap();
                b.set_persistent_data_key(
                    &mut ServerAt { g: host, lp },
                    &persisted,
                    Some(&persisted_value),
                )
                .unwrap();
                assert_eq!(
                    b.persistent_data(&ServerAtRef { g: host, lp: &*lp })
                        .unwrap()
                        .get(&persisted),
                    Some(&persisted_value)
                );
                assert_eq!(
                    b.persistent_data(&ServerAtRef { g: host, lp: &*lp })
                        .unwrap()
                        .get(&key),
                    None
                );
                Err(())
            });
            assert_eq!(
                b.persistent_data(&ServerAtRef { g: game, lp: &*lp }),
                Some(&kept),
                "aborting a transaction restores a dead player's prior persistent data"
            );
            b.set_persistent_data_key(
                &mut ServerAt { g: game, lp },
                &persisted,
                Some(&persisted_value),
            )
            .unwrap();
            assert_eq!(
                b.persistent_data(&ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .get(&persisted),
                Some(&persisted_value)
            );
            game.guest_respawn(lp, 13);
            let at = ServerAtRef { g: game, lp: &*lp };
            let after_respawn = b.persistent_data(&at).unwrap();
            assert_eq!(after_respawn.get(&persisted), Some(&persisted_value));
            assert_eq!(after_respawn.get(&key), None);

            let index = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .connection_index(13)
                .unwrap();
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .remove(index, &mut server.players);
            assert_eq!(
                b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &key, None),
                Err(Stale)
            );
            assert_eq!(b.persistent_data(&ServerAtRef { g: game, lp: &*lp }), None);
            // Client refusal is enforced at compile time (`ClientGame` lacks server player persistent-data ops).
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_respawn_keeps_only_player_persisted() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let b = server_players(game, lp)[1];
            let outside = JavaString::from("outside");
            let persisted = JavaString::from("PlayerPersisted");
            let inside = Tag::compound([("inside", Tag::Int(2))]);
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &outside, Some(&Tag::Int(1)))
                .unwrap();
            b.set_persistent_data_key(&mut ServerAt { g: game, lp }, &persisted, Some(&inside))
                .unwrap();
            let dead_key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            game.server
                .players
                .get_mut(dead_key)
                .unwrap()
                .body_parts()
                .death
                .dead = true;
            game.guest_respawn(lp, 13);
            let at = ServerAtRef { g: game, lp: &*lp };
            let after = b.persistent_data(&at).unwrap();
            assert_eq!(after.get(&persisted), Some(&inside));
            assert_eq!(after.get(&outside), None);
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
