//! A removal a lent turn marks (`MobSyncedWork::mark_removed`) leaves the level as the mod API removes a mob: once, in order, and with its transaction.
use std::sync::mpsc;

use mod_api::__private::entity_types as vt;
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_level::containers::CreakingHeart;
use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
use sunrise_sim::lan::Out;
use sunrise_sim::mobs::creaking_heart;
use sunrise_sim::store::{base::RemovalReason, entity_store::Notice, key::EntityKey};

use crate::game::ServerGame;
use crate::game::native_entity_refs::tests::with_resident_game;
use crate::game::server_side::ServerTurn;

const AT: [f64; 3] = [1.5, 70.0, 1.5];

#[derive(Clone, Debug, PartialEq)]
enum Seen {
    Remove(i32),
    Passengers { vehicle: i32, passengers: Vec<i32> },
}

fn rig(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> mpsc::Receiver<Out> {
    let rx = crate::game::lan::world_spawn_sync_tests::host_for(game, lp);
    game.server.next_entity = game.server.next_entity.max(100);
    let mut player = None;
    let host = game.server.lan.as_mut().unwrap();
    host.hub.guests.update(0, |g| {
        g.dimension = lp.common.lv.dim().id().into();
        g.center = Some((0, 0));
        for x in -1..=1 {
            for z in -1..=1 {
                g.sent_chunks.insert((x, z));
            }
        }
        player = Some(g.player);
    });
    game.server
        .players
        .get_mut(player.unwrap())
        .unwrap()
        .body_parts()
        .body
        .set_position([0.5, 70.0, 0.5]);
    deliver(game, lp, &rx);
    rx
}

fn deliver(game: &mut ServerGame<'_>, lp: &mut ServerTurn, rx: &mpsc::Receiver<Out>) -> Vec<Seen> {
    assert!(game.lan_deliver_arrivals(lp));
    let mut out = Vec::new();
    for packet in rx.try_iter() {
        let bodies = match packet {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(reason) => panic!("the guest was disconnected: {reason:?}"),
        };
        for body in bodies {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            match Clientbound::decode(id, reader.rest()).unwrap() {
                Clientbound::RemoveEntities(p) => out.extend(p.ids.into_iter().map(Seen::Remove)),
                Clientbound::SetPassengers(p) => out.push(Seen::Passengers {
                    vehicle: p.vehicle,
                    passengers: p.passengers,
                }),
                _ => {}
            }
        }
    }
    out
}

fn spawn(game: &mut ServerGame<'_>, lp: &mut ServerTurn, kind: &str) -> (u32, EntityKey) {
    let reason = sunrise_sim::mobs::spawn_rules::Reason::Command;
    let id = game
        .spawn_mob(lp, kind, AT, false, SpawnSite::Finalizing(reason))
        .unwrap_or_else(|| panic!("{kind} spawns"));
    (id, game.mob_key_by_id(lp, id).unwrap())
}

fn mark(game: &mut ServerGame<'_>, lp: &mut ServerTurn, key: EntityKey, via_synced: bool) {
    let reason = RemovalReason::Discarded;
    if via_synced {
        game.with_mob_synced(lp, key, |w| w.mark_removed(reason))
            .unwrap();
    } else {
        game.with_mob_turn(lp, key, |t| t.synced.mark_removed(reason))
            .unwrap();
    }
}

fn left(lp: &ServerTurn, id: u32) -> usize {
    let notices = lp.common.lv.store.notices().released();
    let discarded = |n: &&Notice<_>| match n {
        Notice::Left {
            id: left,
            reason: RemovalReason::Discarded,
            ..
        } => left.get() == id,
        _ => false,
    };
    notices.iter().filter(discarded).count()
}

fn gone(lp: &ServerTurn, key: EntityKey) -> bool {
    !lp.common.lv.store.is_live(key) && !lp.common.lv.bodies.mobs.contains(key)
}

fn removes(seen: &[Seen], id: u32) -> usize {
    seen.iter()
        .filter(|s| **s == Seen::Remove(id as i32))
        .count()
}

fn summon(game: &mut ServerGame<'_>, lp: &mut ServerTurn, command: &str) {
    game.build_registries();
    assert!(
        game.as_console(lp, |g, lp| g.run_command(lp, command)),
        "{command}"
    );
}

#[test]
#[ignore = "daily"]
fn a_with_mob_turn_discard_removes_the_mob_once() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            for via_synced in [false, true] {
                let (id, key) = spawn(game, lp, "minecraft:pig");
                deliver(game, lp, &rx);
                mark(game, lp, key, via_synced);
                assert!(gone(lp, key), "via_synced={via_synced}");
                assert_eq!(left(lp, id), 1, "via_synced={via_synced}");
                let seen = deliver(game, lp, &rx);
                assert_eq!(removes(&seen, id), 1, "via_synced={via_synced}: {seen:?}");
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_with_mob_turn_discard_inside_a_transaction_unwinds_on_abort() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let (id, key) = spawn(game, lp, "minecraft:pig");
            deliver(game, lp, &rx);
            let alive = |lp: &ServerTurn| {
                super::mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            };
            assert!(alive(lp));

            game.storage_scope(lp, |game, lp, _| {
                mark(game, lp, key, false);
                assert_eq!(left(lp, id), 0, "the leave waits for the root commit");
                ((), false)
            });
            assert!(!gone(lp, key));
            assert!(alive(lp));
            assert!(game.entity(lp, id).is_some(), "the abort brings it back");
            assert_eq!(left(lp, id), 0, "an aborted removal is never told");
            assert_eq!(removes(&deliver(game, lp, &rx), id), 0);

            game.storage_scope(lp, |game, lp, _| {
                mark(game, lp, key, false);
                ((), true)
            });
            assert!(gone(lp, key));
            assert_eq!(left(lp, id), 1, "told once at the root commit");
            assert_eq!(removes(&deliver(game, lp, &rx), id), 1);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_with_mob_turn_discard_of_a_rider_dismounts_it() {
    fn passengers_of_the_vehicle(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        rx: &mpsc::Receiver<Out>,
        via_mark: bool,
    ) -> Vec<Vec<i32>> {
        let (vehicle, _) = spawn(game, lp, "minecraft:pig");
        let (rider, rider_key) = spawn(game, lp, "minecraft:skeleton");
        let (v, r) = (
            game.entity(lp, vehicle).unwrap(),
            game.entity(lp, rider).unwrap(),
        );
        assert!(game.entity_start_riding(lp, r, v, true).is_ok());
        game.tick_world(lp, true).unwrap();
        let mounted = deliver(game, lp, rx);
        assert!(mounted.contains(&Seen::Passengers {
            vehicle: vehicle as i32,
            passengers: vec![rider as i32],
        }));
        if via_mark {
            mark(game, lp, rider_key, false);
        } else {
            assert!(game.entity_remove(lp, r, mod_api::RemovalReason::Discarded));
        }
        game.tick_world(lp, true).unwrap();
        let seen = deliver(game, lp, rx);
        assert_eq!(removes(&seen, rider), 1, "{seen:?}");
        seen.into_iter()
            .filter_map(|s| match s {
                Seen::Passengers {
                    vehicle: v,
                    passengers,
                } if v == vehicle as i32 => Some(passengers),
                _ => None,
            })
            .collect()
    }
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let canonical = passengers_of_the_vehicle(game, lp, &rx, false);
            let marked = passengers_of_the_vehicle(game, lp, &rx, true);
            assert_eq!(canonical.last(), Some(&Vec::new()), "{canonical:?}");
            assert_eq!(marked, canonical);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_creaking_torn_down_by_its_heart_leaves_at_once() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let (id, key) = spawn(game, lp, "minecraft:creaking");
            let mut heart = CreakingHeart {
                creaking: Some((Some(id), [0; 4])),
                ..Default::default()
            };
            let particles = game.server.pending_particles.len();
            game.with_heart(lp, (0, 70, 0), &mut heart, false, |h, _, _, host, out| {
                creaking_heart::remove_protector(h, host, false, out);
            })
            .unwrap();
            assert!(gone(lp, key));
            assert_eq!(left(lp, id), 1);
            assert!(heart.creaking.is_none());
            assert_eq!(game.server.pending_particles.len() - particles, 110);
            let death = game.test_positional_sound_count("minecraft:entity.creaking.death");
            assert_eq!(death, Some(&1));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_ticking_mobs_own_mark_still_leaves_through_its_outcome() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            summon(
                game,
                lp,
                "summon minecraft:sulfur_cube 1.5 70 1.5 {fuse:1,NoAI:1b,equipment:{body:{id:\"minecraft:tnt\",count:1}}}",
            );
            let (id, key) = lp
                .common
                .lv
                .store
                .iter_live_bases()
                .find(|(_, base)| base.kind == vt::SULFUR_CUBE)
                .map(|(key, base)| (base.id.get(), key))
                .unwrap();
            deliver(game, lp, &rx);
            game.tick_world(lp, true).unwrap();
            assert!(gone(lp, key));
            let seen = deliver(game, lp, &rx);
            assert_eq!(removes(&seen, id), 1, "{seen:?}");
        });
    });
}
