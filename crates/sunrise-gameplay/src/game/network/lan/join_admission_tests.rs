//! `ChunkMap.addEntity` at the add point: what a watching guest receives, in order, for entities paired, changed and removed between two deliveries.
use std::sync::{Arc, mpsc};

use mod_api::__private::entity_types as vt;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_protocol::{
    buf::Reader,
    entity_data::{Value, serializer},
    item::Stack,
    packets::play::Clientbound,
};
use sunrise_sim::lan::Out;
use sunrise_sim::store::key::EntityKey;

use crate::game::ServerGame;
use crate::game::native_entity_refs::tests::{
    prepare_entity_ticking_neighborhood, ruby_types_root, run_fresh_cases, with_game_at,
    with_resident_game,
};
use crate::game::server_side::ServerTurn;

/// Where the tests spawn: inside the guest's sent chunks.
pub(super) const AT: [f64; 3] = [1.5, 70.0, 1.5];
/// A column no chunk is loaded for, so an entity there parks.
pub(super) const FAR: [f64; 3] = [640.5, 70.0, 0.5];

/// One tracker packet a guest received, removals one id each.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Seen {
    Add {
        id: i32,
        kind: i32,
    },
    Event {
        id: i32,
        event: i8,
    },
    Remove(i32),
    Passengers {
        vehicle: i32,
        passengers: Vec<i32>,
    },
    Data {
        id: i32,
        values: Vec<(u8, i32, Value)>,
    },
    Equipment {
        id: i32,
        slots: Vec<(u8, Option<Stack>)>,
    },
    PositionSync(i32),
}

impl Seen {
    pub(super) fn id(&self) -> i32 {
        match *self {
            Seen::Add { id, .. }
            | Seen::Event { id, .. }
            | Seen::Remove(id)
            | Seen::Data { id, .. }
            | Seen::Equipment { id, .. }
            | Seen::PositionSync(id) => id,
            Seen::Passengers { vehicle, .. } => vehicle,
        }
    }

    /// Whether the packet belongs to a `Pair`'s body after its `AddEntity` (`sendPairingData`).
    pub(super) fn pairing_detail(&self) -> bool {
        matches!(self, Seen::Data { .. } | Seen::Equipment { .. })
    }
}

/// A host with one placed guest watching the overworld origin, its tracker started and its outbox drained.
pub(super) fn rig(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> mpsc::Receiver<Out> {
    let rx = rig_unwatched(game, lp);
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

/// A host whose only guest is in another dimension, the turn level's tracker started.
pub(super) fn rig_unwatched(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> mpsc::Receiver<Out> {
    let rx = super::world_spawn_sync_tests::host_for(game, lp);
    game.server.next_entity = game.server.next_entity.max(100);
    deliver(game, lp, &rx);
    rx
}

/// A delivery point, then everything the guest received.
pub(super) fn deliver(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    rx: &mpsc::Receiver<Out>,
) -> Vec<Seen> {
    assert!(game.lan_deliver_arrivals(lp));
    seen(rx)
}

/// The tracker packets the guest received so far, in order.
pub(super) fn seen(rx: &mpsc::Receiver<Out>) -> Vec<Seen> {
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
                Clientbound::AddEntity(p) => out.push(Seen::Add {
                    id: p.id,
                    kind: p.kind,
                }),
                Clientbound::EntityEvent(p) => out.push(Seen::Event {
                    id: p.id,
                    event: p.event,
                }),
                Clientbound::RemoveEntities(p) => out.extend(p.ids.into_iter().map(Seen::Remove)),
                Clientbound::SetPassengers(p) => out.push(Seen::Passengers {
                    vehicle: p.vehicle,
                    passengers: p.passengers,
                }),
                Clientbound::SetEntityData(p) => out.push(Seen::Data {
                    id: p.id,
                    values: p.values,
                }),
                Clientbound::SetEquipment(p) => out.push(Seen::Equipment {
                    id: p.id,
                    slots: p.slots,
                }),
                Clientbound::EntityPositionSync(p) => out.push(Seen::PositionSync(p.id)),
                _ => {}
            }
        }
    }
    out
}

/// The packets about `ids` without the pairing bodies: adds, events, passengers, pose syncs and removals.
pub(super) fn trace(seen: &[Seen], ids: &[u32]) -> Vec<Seen> {
    seen.iter()
        .filter(|s| !s.pairing_detail() && ids.contains(&(s.id() as u32)))
        .cloned()
        .collect()
}

/// The `Pair` of `id`: its `AddEntity` and the pairing packets that follow it.
pub(super) fn pair_of(seen: &[Seen], id: u32) -> Vec<Seen> {
    let id = id as i32;
    let start = seen
        .iter()
        .position(|s| matches!(s, Seen::Add { id: add, .. } if *add == id))
        .unwrap_or_else(|| panic!("entity {id} was never paired: {seen:?}"));
    let mut pair = vec![seen[start].clone()];
    pair.extend(
        seen[start + 1..]
            .iter()
            .take_while(|s| s.pairing_detail() || matches!(s, Seen::Passengers { .. }))
            .filter(|s| s.id() == id)
            .cloned(),
    );
    pair
}

/// The data values the `Pair` of `id` carried.
pub(super) fn pair_data(seen: &[Seen], id: u32) -> Vec<(u8, i32, Value)> {
    pair_of(seen, id)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Data { values, .. } => Some(values),
            _ => None,
        })
        .flatten()
        .collect()
}

pub(super) fn add(id: u32) -> Seen {
    Seen::Add {
        id: id as i32,
        kind: -1,
    }
}

/// `trace` with every add's kind blanked, for comparing orders.
pub(super) fn order(seen: &[Seen], ids: &[u32]) -> Vec<Seen> {
    trace(seen, ids)
        .into_iter()
        .map(|s| match s {
            Seen::Add { id, .. } => Seen::Add { id, kind: -1 },
            other => other,
        })
        .collect()
}

pub(super) fn event(id: u32, event: i8) -> Seen {
    Seen::Event {
        id: id as i32,
        event,
    }
}

pub(super) fn remove(id: u32) -> Seen {
    Seen::Remove(id as i32)
}

/// A `minecraft:` mob spawned through its add point (`EntityType.spawn`): its wire id.
pub(super) fn spawn(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    kind: &str,
    at: [f64; 3],
) -> u32 {
    let reason = sunrise_sim::mobs::spawn_rules::Reason::Command;
    game.spawn_mob(lp, kind, at, false, SpawnSite::Finalizing(reason))
        .unwrap_or_else(|| panic!("{kind} spawns"))
}

/// A mob created into the store with no add point yet (`EntityType.create`): its wire id and key.
pub(super) fn create(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    kind: &str,
    at: [f64; 3],
) -> (u32, EntityKey) {
    let id = game
        .spawn_mob_raw(lp, kind, at, false)
        .unwrap_or_else(|| panic!("{kind} is created"));
    (id, game.mob_key_by_id(lp, id).unwrap())
}

/// `Entity.discard` through the mod API's removal.
pub(super) fn discard(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32) {
    let entity = game.entity(lp, id).unwrap();
    assert!(game.entity_remove(lp, entity, mod_api::RemovalReason::Discarded));
}

/// A store entity of `kind` with wire id `id` and no family body or add point (`put_body`'s spawn).
pub(super) fn put_bare(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    kind: mod_api::EntityTypeKey,
    at: [f64; 3],
) -> EntityKey {
    let at = Vec3::new(at[0], at[1], at[2]);
    let base = sunrise_sim::store::base::EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        sunrise_sim::store::base::u128_to_uuid(u128::from(id)),
        at,
        sunrise_sim::store::base::DEFAULT_MAX_AIR,
    );
    let mut edit = game.edit_server_tx(lp);
    let key = edit
        .spawn(
            base,
            sunrise_sim::store::cold::ColdBase::new(),
            sunrise_core::geometry::Aabb::unit_cube(at),
            true,
        )
        .unwrap();
    edit.commit().unwrap();
    key
}

/// A pig body with wire id `id` put in the store with no add point.
pub(super) fn put_pig(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    at: [f64; 3],
) -> EntityKey {
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
    super::tests::put_mob_key(game, lp, id, vt::PIG, Vec3::new(at[0], at[1], at[2]), mob)
}

pub(super) fn tracked(lp: &ServerTurn, id: u32) -> bool {
    lp.common.lv.store.tracker().contains(id)
}

pub(super) fn load_column(lp: &mut ServerTurn, at: [f64; 3]) {
    let (x, z) = ((at[0] as i32) >> 4, (at[2] as i32) >> 4);
    lp.common
        .lv
        .world
        .chunks
        .insert((x, z), Arc::new(sunrise_level::chunk::Chunk::empty(x, z)));
}

pub(super) fn summon(game: &mut ServerGame<'_>, lp: &mut ServerTurn, command: &str) {
    game.build_registries();
    assert!(
        game.as_console(lp, |g, lp| g.run_command(lp, command)),
        "{command}"
    );
}

/// The wire id of the live entity of `kind` the store lists first.
pub(super) fn mob_of(lp: &ServerTurn, kind: mod_api::EntityTypeKey) -> u32 {
    lp.common
        .lv
        .store
        .iter_live_bases()
        .find(|(_, base)| base.kind == kind)
        .map(|(_, base)| base.id.get())
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_same_tick_spawn_event_and_removal_reach_an_eligible_guest_in_order() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let pig = spawn(game, lp, "minecraft:pig", AT);
            game.lan_entity_event(lp, pig as i32, 3, AT);
            discard(game, lp, pig);
            let seen = deliver(game, lp, &rx);
            assert_eq!(order(&seen, &[pig]), [add(pig), event(pig, 3), remove(pig)]);
            assert!(!tracked(lp, pig));
        });
    });
}

#[test]
#[ignore = "daily"]
fn events_of_two_entities_keep_their_emission_order_through_removal() {
    for paired_earlier in [false, true] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                let a = spawn(game, lp, "minecraft:pig", AT);
                if paired_earlier {
                    deliver(game, lp, &rx);
                }
                let b = spawn(game, lp, "minecraft:cow", AT);
                game.lan_entity_event(lp, a as i32, 2, AT);
                game.lan_entity_event(lp, b as i32, 2, AT);
                discard(game, lp, b);
                discard(game, lp, a);
                let seen = deliver(game, lp, &rx);
                let mut expected = if paired_earlier {
                    vec![add(b)]
                } else {
                    vec![add(a), add(b)]
                };
                expected.extend([event(a, 2), event(b, 2), remove(b), remove(a)]);
                assert_eq!(
                    order(&seen, &[a, b]),
                    expected,
                    "paired earlier: {paired_earlier}"
                );
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_mod_entity_event_inside_a_transaction_rides_the_journal() {
    for commit in [true, false] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                let pig = game.storage_scope(lp, |game, lp, _| {
                    let pig = spawn(game, lp, "minecraft:pig", AT);
                    let entity = game.entity(lp, pig).unwrap();
                    assert!(game.entity_broadcast_event(lp, entity, 3));
                    discard(game, lp, pig);
                    (pig, commit)
                });
                let seen = deliver(game, lp, &rx);
                if commit {
                    assert_eq!(order(&seen, &[pig]), [add(pig), event(pig, 3), remove(pig)]);
                } else {
                    assert!(trace(&seen, &[pig]).is_empty(), "{seen:?}");
                }
                assert!(!tracked(lp, pig), "commit: {commit}");
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_reused_id_pairs_its_replacement_after_the_old_removal() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let id = game.server.next_entity + 50;
            let old = put_pig(game, lp, id, AT);
            game.lan_add_joined(lp, old);
            let first = deliver(game, lp, &rx);
            let Some(Seen::Add { kind: pig_kind, .. }) = pair_of(&first, id).first().cloned() else {
                unreachable!("pair_of starts at the add")
            };
            discard(game, lp, id);
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let at = Vec3::new(AT[0], AT[1], AT[2]);
            let replacement = super::tests::put_mob_key(game, lp, id, vt::COW, at, sunrise_sim::mobs::Mob::new(kind, 0.0));
            game.lan_add_joined(lp, replacement);
            game.lan_entity_event(lp, id as i32, 2, AT);
            let seen = deliver(game, lp, &rx);
            let trace = trace(&seen, &[id]);
            assert!(
                matches!(trace.as_slice(), [Seen::Remove(r), Seen::Add { id: a, kind }, Seen::Event { id: e, event: 2 }] if *r == id as i32 && *a == id as i32 && *kind != pig_kind && *e == id as i32),
                "{trace:?}"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_inner_scope_add_point_leaves_the_outer_spawn_unadmitted() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let (outer, inner) = game.storage_scope(lp, |game, lp, _| {
                let (outer, outer_key) = create(game, lp, "minecraft:pig", AT);
                let inner = game.storage_scope(lp, |game, lp, _| {
                    (spawn(game, lp, "minecraft:cow", AT), true)
                });
                assert!(tracked(lp, inner));
                assert!(
                    !tracked(lp, outer),
                    "the inner add point took the outer spawn"
                );
                game.lan_add_joined(lp, outer_key);
                ((outer, inner), true)
            });
            let seen = deliver(game, lp, &rx);
            assert_eq!(order(&seen, &[outer, inner]), [add(inner), add(outer)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_scoped_join_with_dirty_effects_rolls_back_cleanly() {
    const EFFECT_PARTICLES: u8 = 10;
    for commit in [false, true] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                let (pig, key) = create(game, lp, "minecraft:pig", AT);
                summon(game, lp, "effect give @e[type=minecraft:pig] minecraft:speed 30 0");
                assert!(lp.common.lv.bodies.mobs.get(key).unwrap().effects_dirty);
                let before = non_default(lp, key);
                game.storage_scope(lp, |game, lp, _| {
                    game.lan_add_joined(lp, key);
                    ((), commit)
                });
                if commit {
                    let first = deliver(game, lp, &rx);
                    let data = pair_data(&first, pig);
                    let particles = |values: &[(u8, i32, Value)]| {
                        values.iter().find(|e| e.0 == EFFECT_PARTICLES).cloned()
                    };
                    let projected = particles(&non_default(lp, key));
                    assert!(projected.is_some(), "the pairing projected the effects");
                    // `sendPairingData` sends the snapshot the `ServerEntity` constructor cached before `updateDataBeforeSync`.
                    assert_eq!(particles(&data), particles(&before), "{data:?}");
                    assert_ne!(particles(&data), projected, "{data:?}");
                    game.tick_world(lp, true).unwrap();
                    let later = seen(&rx);
                    assert!(
                        later.iter().any(|s| matches!(s, Seen::Data { id, values } if *id == pig as i32 && particles(values) == projected)),
                        "{later:?}"
                    );
                } else {
                    assert!(!tracked(lp, pig));
                    assert_eq!(non_default(lp, key), before);
                    assert!(lp.common.lv.bodies.mobs.get(key).unwrap().effects_dirty);
                }
            });
        });
    }
}

/// The entity's packed non-default data, as a pairing reads it.
fn non_default(lp: &ServerTurn, key: EntityKey) -> Vec<(u8, i32, Value)> {
    let mut packed = Vec::new();
    sunrise_sim::lan::track::pack_entity_non_default(&lp.common.lv.store, key, &mut packed);
    packed.iter().map(|e| e.to_wire()).collect()
}

#[test]
#[ignore = "daily"]
fn a_new_sulfur_cubes_pairing_carries_its_fuse_and_ground() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            summon(
                game,
                lp,
                "summon minecraft:sulfur_cube 1.5 70 1.5 {fuse:40,wasOnGround:1b,NoAI:1b}",
            );
            let cube = mob_of(lp, vt::SULFUR_CUBE);
            let seen = deliver(game, lp, &rx);
            let data = pair_data(&seen, cube);
            assert!(
                data.contains(&(19, serializer::INT, Value::Int(40))),
                "{data:?}"
            );
            let key = game.mob_key_by_id(lp, cube).unwrap();
            assert!(
                lp.common.lv.bodies.mobs.get(key).unwrap().extra.flag2,
                "wasOnGround was set before the add"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_jockey_pairs_root_first_and_resends_passengers_at_the_first_pass() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            summon(game, lp, "summon minecraft:spider 1.5 70 1.5 {NoAI:1b,Passengers:[{id:\"minecraft:skeleton\",NoAI:1b}]}");
            let spider = mob_of(lp, vt::SPIDER);
            let skeleton = mob_of(lp, vt::SKELETON);
            let joined = deliver(game, lp, &rx);
            let rides = Seen::Passengers {
                vehicle: spider as i32,
                passengers: vec![skeleton as i32],
            };
            let spider_pair = pair_of(&joined, spider);
            assert!(spider_pair.contains(&rides), "{spider_pair:?}");
            let trace = order(&joined, &[spider, skeleton]);
            // The skeleton's own pairing resends its vehicle's passengers (`sendPairingData`).
            assert_eq!(
                trace,
                [add(spider), rides.clone(), add(skeleton), rides.clone()]
            );
            game.tick_world(lp, true).unwrap();
            let pass = seen(&rx);
            assert_eq!(pass.iter().filter(|s| **s == rides).count(), 1, "{pass:?}");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_conversion_pairs_the_new_mob_before_removing_the_old() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let (pig, key) = create(game, lp, "minecraft:pig", AT);
            game.lan_add_joined(lp, key);
            deliver(game, lp, &rx);
            let from = lp.common.lv.bodies.mobs.get(key).cloned().unwrap();
            let params = sunrise_sim::mobs::conversion::Params::KEEP_ALL;
            let piglin = game
                .convert_to(
                    lp,
                    key,
                    &from,
                    "minecraft:zombified_piglin",
                    params,
                    true,
                    |_, _, _| {},
                )
                .unwrap();
            let seen = deliver(game, lp, &rx);
            assert_eq!(order(&seen, &[pig, piglin]), [add(piglin), remove(pig)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_happy_ghast_still_edge_follows_its_pairing() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let ghast = spawn(game, lp, "minecraft:happy_ghast", AT);
            let key = game.mob_key_by_id(lp, ghast).unwrap();
            game.set_happy_ghast_still_timeout(lp, key, 10);
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                order(&seen, &[ghast]),
                [add(ghast), Seen::PositionSync(ghast as i32)]
            );
        });
    });
}

/// The `ClientboundEntityPositionSyncPacket`s a guest received so far.
fn position_syncs(
    rx: &mpsc::Receiver<Out>,
) -> Vec<sunrise_protocol::packets::play::EntityPositionSync> {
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
            if let Clientbound::EntityPositionSync(p) =
                Clientbound::decode(id, reader.rest()).unwrap()
            {
                out.push(p);
            }
        }
    }
    out
}

#[test]
#[ignore = "daily"]
fn a_happy_ghast_still_edge_sends_the_pose_it_was_taken_at() {
    use sunrise_sim::mobs::happy_ghast;
    use sunrise_sim::store::base::BaseFlags;
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let ghast = spawn(game, lp, "minecraft:happy_ghast", AT);
            let key = game.mob_key_by_id(lp, ghast).unwrap();
            deliver(game, lp, &rx);
            game.with_mob_turn(lp, key, |t| {
                t.base.yaw = 90.0;
                t.base.pitch = 10.0;
                t.base.flags.insert(BaseFlags::ON_GROUND);
                happy_ghast::set_still_timeout(t.mob, t.base, t.synced, 10);
                t.base.yaw = 180.0;
                t.base.pitch = -20.0;
                t.base.flags.remove(BaseFlags::ON_GROUND);
            })
            .unwrap();
            game.publish_happy_ghast_still_edge(lp, key);
            assert!(game.lan_deliver_arrivals(lp));
            let syncs = position_syncs(&rx);
            let [sync] = syncs.as_slice() else {
                panic!("one pose sync expected: {syncs:?}");
            };
            assert_eq!(sync.id, ghast as i32);
            assert_eq!(sync.path.end(), AT);
            assert_eq!((sync.yaw, sync.pitch, sync.on_ground), (90.0, 10.0, true));
            game.publish_happy_ghast_still_edge(lp, key);
            assert!(game.lan_deliver_arrivals(lp));
            assert!(position_syncs(&rx).is_empty(), "the edge was taken once");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_placed_jockey_admits_its_vehicle_with_it() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            game.set_difficulty_forced(lp, 2);
            let (chicken, _) = create(game, lp, "minecraft:chicken", AT);
            let (zombie, _) = create(game, lp, "minecraft:zombie", AT);
            game.seat_pending_rides(
                lp,
                &[sunrise_sim::mobs::finalize::PendingRide {
                    rider: zombie,
                    vehicle: chicken,
                }],
            );
            let bucket = sunrise_items::items::ItemStack::new("minecraft:cod_bucket", 1);
            game.mob_placed(lp, zombie, &bucket).unwrap();
            assert!(
                tracked(lp, chicken),
                "the chicken vehicle has no tracker row"
            );
            assert!(tracked(lp, zombie));
            let seen = deliver(game, lp, &rx);
            let adds: Vec<Seen> = order(&seen, &[chicken, zombie])
                .into_iter()
                .filter(|s| matches!(s, Seen::Add { .. }))
                .collect();
            assert_eq!(adds, [add(chicken), add(zombie)], "{seen:?}");
            let rides = Seen::Passengers {
                vehicle: chicken as i32,
                passengers: vec![zombie as i32],
            };
            assert!(seen.contains(&rides), "{seen:?}");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_join_in_an_inaccessible_section_pairs_once_accessible() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let (pig, key) = create(game, lp, "minecraft:pig", FAR);
            game.lan_add_joined(lp, key);
            assert!(
                !tracked(lp, pig),
                "it parks until its section is accessible"
            );
            deliver(game, lp, &rx);
            assert!(!tracked(lp, pig));
            load_column(lp, FAR);
            deliver(game, lp, &rx);
            assert!(tracked(lp, pig), "the parked arrival pairs once accessible");
        });
    });
}

#[test]
#[ignore = "daily"]
fn add_points_allocate_nothing_off_lan_and_only_row_building_when_unwatched() {
    use sunrise_threads::allocation_count::measure;
    // (a) LAN off: the add point is free.
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            assert!(game.server.lan.is_none());
            let before = game.server.next_entity;
            let (_, key) = create(game, lp, "minecraft:pig", AT);
            assert_eq!(measure(|| game.lan_add_joined(lp, key)).1, 0);
            assert_eq!(measure(|| game.lan_add_joined_since(lp, before)).1, 0);
        });
    });
    // (b) A tracked level nobody watches: row building only, no guest scan.
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig_unwatched(game, lp);
            let warm = spawn(game, lp, "minecraft:pig", AT);
            discard(game, lp, warm);
            deliver(game, lp, &rx);
            let (pig, key) = create(game, lp, "minecraft:pig", AT);
            let caps = game.server.lan.as_ref().unwrap().live_scratch.capacities();
            let riders = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .track_riders_capacity();
            let (_, allocs) = measure(|| game.lan_add_joined(lp, key));
            assert!(allocs <= 3, "{allocs} allocations");
            assert!(tracked(lp, pig));
            assert_eq!(
                game.server.lan.as_ref().unwrap().live_scratch.capacities(),
                caps
            );
            assert_eq!(
                game.server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .track_riders_capacity(),
                riders,
                "the add point builds no guest scan"
            );
        });
    });
    // (c) A warmed idle tick with a watcher: delivery and an empty batch are free.
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let warm = spawn(game, lp, "minecraft:pig", AT);
            discard(game, lp, warm);
            spawn(game, lp, "minecraft:pig", AT);
            game.tick_world(lp, true).unwrap();
            game.tick_world(lp, true).unwrap();
            seen(&rx);
            assert_eq!(measure(|| game.lan_deliver_arrivals(lp)).1, 0);
            assert_eq!(measure(|| game.lan_add_joined_batch(lp, &[])).1, 0);
        });
    });
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "daily"]
#[should_panic(expected = "no ChunkMap.addEntity")]
fn a_join_with_no_add_point_trips_the_debug_check() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let id = game.server.next_entity + 50;
            put_pig(game, lp, id, AT);
            deliver(game, lp, &rx);
        });
    });
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "daily"]
fn the_initial_sweep_parked_joins_and_untracked_kinds_pass_the_debug_check() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let id = game.server.next_entity.max(100) + 50;
            put_pig(game, lp, id, AT);
            let rx = rig(game, lp);
            assert!(tracked(lp, id), "the initial sweep admits it");
            let parked = put_pig(game, lp, id + 1, FAR);
            game.lan_add_joined(lp, parked);
            deliver(game, lp, &rx);
            assert!(!tracked(lp, id + 1));
            let in_batch = put_pig(game, lp, id + 2, FAR);
            game.lan_add_joined(lp, in_batch);
            load_column(lp, FAR);
            deliver(game, lp, &rx);
            assert!(
                tracked(lp, id + 1) && tracked(lp, id + 2),
                "the parked sweep admits both"
            );
            put_bare(game, lp, id + 3, vt::MARKER, AT);
            deliver(game, lp, &rx);
            assert!(!tracked(lp, id + 3));
        });
    });
}

/// A spawn flow that configures its entity between `EntityType.create` and `addFreshEntity`.
#[derive(Clone, Copy, Debug)]
enum Configured {
    PlayerEgg,
    DispenserEgg,
    PlayerBucket,
    DispenserBucket,
    RaidBuffs,
    RocketBoost,
    SkeletonTrap,
}

const DATA_CUSTOM_NAME: u8 = 2;
const DATA_SILENT: u8 = 4;
const DATA_FROM_BUCKET: u8 = 16;
const DATA_ATTACHED_TO_TARGET: u8 = 9;
const SLOT_MAINHAND: u8 = 0;
const SLOT_HEAD: u8 = 5;

/// A pig spawn egg with a custom name component and silent entity data.
fn configured_egg() -> sunrise_items::items::ItemStack {
    use sunrise_core::nbt::Tag;
    let mut egg = sunrise_items::items::ItemStack::new("minecraft:pig_spawn_egg", 1);
    egg.data_mut().custom_name = Some(Tag::String("Configured".into()));
    egg.data_mut().set_other(
        "minecraft:entity_data",
        Some(Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("Silent", Tag::Byte(1)),
        ])),
    );
    egg
}

/// A cod bucket whose bucket entity data makes the cod silent.
fn configured_bucket() -> sunrise_items::items::ItemStack {
    use sunrise_core::nbt::Tag;
    let mut bucket = sunrise_items::items::ItemStack::new("minecraft:cod_bucket", 1);
    bucket.data_mut().set_other(
        "minecraft:bucket_entity_data",
        Some(Tag::compound([("Silent", Tag::Byte(1))])),
    );
    bucket
}

/// The wire ids of every live entity of `kind`.
fn all_of(lp: &ServerTurn, kind: mod_api::EntityTypeKey) -> Vec<u32> {
    lp.common
        .lv
        .store
        .iter_live_bases()
        .filter(|(_, base)| base.kind == kind)
        .map(|(_, base)| base.id.get())
        .collect()
}

/// The slots the `Pair` of `id` equipped.
fn pair_equipment(seen: &[Seen], id: u32) -> Vec<(u8, Option<Stack>)> {
    pair_of(seen, id)
        .into_iter()
        .filter_map(|s| match s {
            Seen::Equipment { slots, .. } => Some(slots),
            _ => None,
        })
        .flatten()
        .collect()
}

fn assert_egg_configured(seen: &[Seen], pig: u32) {
    let data = pair_data(seen, pig);
    assert!(
        data.contains(&(DATA_SILENT, serializer::BOOLEAN, Value::Bool(true))),
        "{data:?}"
    );
    assert!(
        data.iter()
            .any(|e| e.0 == DATA_CUSTOM_NAME && matches!(e.2, Value::OptText(Some(_)))),
        "{data:?}"
    );
}

fn assert_bucket_configured(seen: &[Seen], cod: u32) {
    let data = pair_data(seen, cod);
    for slot in [DATA_FROM_BUCKET, DATA_SILENT] {
        assert!(
            data.contains(&(slot, serializer::BOOLEAN, Value::Bool(true))),
            "{slot}: {data:?}"
        );
    }
}

/// Drives one configured flow with a watching guest and checks its `Pair` carries the configuration.
fn pair_configured(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    rx: &mpsc::Receiver<Out>,
    flow: Configured,
) {
    use sunrise_core::geometry::Direction;
    match flow {
        Configured::PlayerEgg => {
            lp.pl.permission = 2;
            game.set_mode_id(lp, 0);
            game.server.forced_hit = Some(sunrise_gameplay_common::game::Hit {
                pos: [1, 69, 1],
                face: [0, 1, 0],
                point: [1.5, 70.0, 1.5],
                inside: false,
            });
            let egg = configured_egg();
            lp.common.pl.inventory[lp.common.pl.selected] = Some(egg.clone());
            assert!(game.use_spawn_egg(lp, &egg).unwrap());
            let pig = mob_of(lp, vt::PIG);
            assert_egg_configured(&deliver(game, lp, rx), pig);
        }
        Configured::DispenserEgg => {
            game.dispense_spawn_egg(lp, (1, 69, 1), Direction::Up, configured_egg())
                .unwrap();
            let pig = mob_of(lp, vt::PIG);
            assert_egg_configured(&deliver(game, lp, rx), pig);
        }
        Configured::PlayerBucket => {
            let cod = game
                .spawn_mob_at(lp, "minecraft:cod", (1, 70, 1), true)
                .expect("the cod is created");
            game.mob_placed(lp, cod, &configured_bucket()).unwrap();
            assert_bucket_configured(&deliver(game, lp, rx), cod);
        }
        Configured::DispenserBucket => {
            game.dispense_filled_bucket(lp, (1, 69, 1), Direction::Up, configured_bucket())
                .unwrap();
            let cod = mob_of(lp, vt::COD);
            assert_bucket_configured(&deliver(game, lp, rx), cod);
        }
        Configured::RaidBuffs => {
            game.set_difficulty_forced(lp, 2);
            let raider = sunrise_sim::raid::RaiderType::Pillager;
            let pillager = game
                .spawn_raider(lp, raider, [1, 69, 1], 7, 8, false, 1.0)
                .expect("the pillager spawns");
            let seen = deliver(game, lp, rx);
            let gear = pair_equipment(&seen, pillager);
            assert!(
                gear.iter().any(|(slot, stack)| *slot == SLOT_MAINHAND
                    && stack.as_ref().is_some_and(|s| !s.added.is_empty())),
                "the post-wave-5 crossbow's enchantments: {gear:?}"
            );
        }
        Configured::RocketBoost => {
            use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
            let at = Vec3::new(AT[0], AT[1], AT[2]);
            let body = Box::new(sunrise_sim::motion::PlayerMotion::new(
                game.common.motion,
                at,
            ));
            let (target, rocket) = game.with_console_body(lp, body, |game, lp| {
                lp.common.pl.player.as_mut().unwrap().fall_flying = true;
                let rocket = sunrise_items::items::ItemStack::new("minecraft:firework_rocket", 1);
                assert!(game.boost_firework(lp, &rocket));
                (game.own_entity_id(lp), mob_of(lp, vt::FIREWORK_ROCKET))
            });
            let data = pair_data(&deliver(game, lp, rx), rocket);
            let attached = (
                DATA_ATTACHED_TO_TARGET,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id(target + 1),
            );
            assert!(data.contains(&attached), "{data:?}");
        }
        Configured::SkeletonTrap => {
            summon(
                game,
                lp,
                "summon minecraft:skeleton_horse 1.5 70 1.5 {SkeletonTrap:1b,NoAI:1b}",
            );
            let horse = mob_of(lp, vt::SKELETON_HORSE);
            deliver(game, lp, rx);
            game.spring_skeleton_trap(lp, horse);
            let seen = deliver(game, lp, rx);
            let skeletons = all_of(lp, vt::SKELETON);
            assert_eq!(
                skeletons.len(),
                4,
                "one rider for the trap and each new horse"
            );
            for skeleton in skeletons {
                let gear = pair_equipment(&seen, skeleton);
                assert!(
                    gear.iter()
                        .any(|(slot, stack)| *slot == SLOT_HEAD && stack.is_some()),
                    "skeleton {skeleton}: {gear:?}"
                );
                assert!(
                    seen.iter().any(|s| matches!(s, Seen::Passengers { passengers, .. } if passengers.contains(&(skeleton as i32)))),
                    "skeleton {skeleton} was paired unseated: {seen:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "daily"]
fn configured_spawns_pair_after_their_configuration() {
    for flow in [
        Configured::PlayerEgg,
        Configured::DispenserEgg,
        Configured::PlayerBucket,
        Configured::DispenserBucket,
        Configured::RaidBuffs,
        Configured::RocketBoost,
        Configured::SkeletonTrap,
    ] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                pair_configured(game, lp, &rx, flow);
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_teleported_vehicle_tree_pairs_passengers_first() {
    use crate::game::server_side::Dim;
    use crate::game::server_side::commands_common::Target;
    use crate::game::server_side::levels::LevelId;
    fn in_nether<'g, R>(
        game: &mut ServerGame<'g>,
        lp: &mut ServerTurn,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn) -> R,
    ) -> R {
        let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
        game.run_in_level(lp, nether, f).unwrap()
    }
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::Nether).unwrap();
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let rx = rig_unwatched(game, lp);
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.center = Some((0, 0));
                for x in -1..=1 {
                    for z in -1..=1 {
                        g.sent_chunks.insert((x, z));
                    }
                }
            });
            in_nether(game, lp, |game, lp| {
                load_column(lp, AT);
                deliver(game, lp, &rx);
            });
            summon(game, lp, "summon minecraft:spider 1.5 70 1.5 {NoAI:1b,Passengers:[{id:\"minecraft:skeleton\",NoAI:1b}]}");
            let spider = mob_of(lp, vt::SPIDER);
            seen(&rx);
            assert!(game.teleport_to_level(lp, Target::Mob(spider), Dim::Nether, AT, None));
            game.drain_transfers(lp);
            let (seen, spider, skeleton) = in_nether(game, lp, |game, lp| {
                let seen = deliver(game, lp, &rx);
                (seen, mob_of(lp, vt::SPIDER), mob_of(lp, vt::SKELETON))
            });
            let adds: Vec<Seen> = order(&seen, &[spider, skeleton])
                .into_iter()
                .filter(|s| matches!(s, Seen::Add { .. }))
                .collect();
            assert_eq!(adds, [add(skeleton), add(spider)], "{seen:?}");
        });
    });
}

/// A baby zombie finalized with the rolls of a chicken jockey and not yet added, with its chicken's wire id: finalizeSpawn has already added the chicken.
fn finalized_chicken_jockey(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
) -> (crate::game::server_side::natural_spawning::NewMob, u32) {
    use sunrise_core::random::{LegacyRandom, LevelRandom};
    use sunrise_sim::mobs::{finalize::Group, spawn_rules::Reason};
    for seed in 0..10_000 {
        *lp.common.lv.world.random.get_mut() = LevelRandom::for_level(LegacyRandom::new(seed));
        let mut zombie = game
            .create_mob_reason(lp, "minecraft:zombie", AT, false, SpawnSite::Raw, None)
            .expect("a zombie is created");
        let minted = game.server.next_entity;
        let difficulty = game.common.local_difficulty(&lp.common, AT);
        let group = Group::Zombie {
            baby: true,
            jockey: true,
            husk: None,
        };
        game.finalize_grouped(
            lp,
            &mut zombie,
            &difficulty,
            Reason::MobSummoned,
            Some(group),
        );
        if game.server.next_entity > minted {
            assert_eq!(game.server.next_entity, minted + 1, "only the chicken");
            return (zombie, game.server.next_entity);
        }
        game.discard_unjoined_mob::<()>(lp, zombie.base.id.get());
    }
    panic!("no seed rolled a chicken jockey");
}

/// The wire ids of `ids` that guest packets named as a subject, a vehicle or a passenger.
fn named(seen: &[Seen], id: u32) -> bool {
    seen.iter().any(|s| {
        s.id() == id as i32
            || matches!(s, Seen::Passengers { passengers, .. } if passengers.contains(&(id as i32)))
    })
}

#[test]
#[ignore = "daily"]
fn a_finalized_chicken_jockey_pairs_its_chicken_before_the_zombie_once() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            game.set_difficulty_forced(lp, 2);
            let (zombie, chicken) = finalized_chicken_jockey(game, lp);
            assert_eq!(all_of(lp, vt::CHICKEN), [chicken]);
            assert!(tracked(lp, chicken), "finalizeSpawn adds the chicken");
            let joined = game
                .insert_spawned_mob(lp, zombie)
                .expect("the zombie joins");
            game.lan_add_joined_batch(lp, &joined.keys);
            let zombie = joined.id;
            assert!(tracked(lp, zombie));
            let seen = deliver(game, lp, &rx);
            let adds: Vec<Seen> = order(&seen, &[chicken, zombie])
                .into_iter()
                .filter(|s| matches!(s, Seen::Add { .. }))
                .collect();
            assert_eq!(adds, [add(chicken), add(zombie)], "{seen:?}");
            let rides = Seen::Passengers {
                vehicle: chicken as i32,
                passengers: vec![zombie as i32],
            };
            assert!(seen.contains(&rides), "{seen:?}");
        });
    });
}

/// Cancels the join of every entity of `kind`.
struct Veto(&'static str);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Veto {
    fn entity_join_level(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::EntityJoinLevelEvent<'_>,
    ) -> mod_api::Flow {
        if event.kind == self.0 {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// Runs `test` in a fresh process with a mod cancelling the joins of `kind`, on a rigged level whose earlier joins are already announced.
fn with_veto(
    name: &str,
    kind: &'static str,
    test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn, &mpsc::Receiver<Out>),
) {
    use crate::game::native_entity_refs::tests::run_fresh_cases;
    if run_fresh_cases(name, "SUNRISE_JOIN_ADMISSION_CHILD", &["veto"]) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("veto", Box::new(Veto(kind)))].into();
    mod_platform::testing::with_mods(mods, || {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                game.native_joins_skip(lp);
                game.set_difficulty_forced(lp, 2);
                test(game, lp, &rx);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_vetoed_zombie_leaves_its_finalizespawn_chicken_live_and_tracked() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_vetoed_zombie_leaves_its_finalizespawn_chicken_live_and_tracked";
    with_veto(NAME, "minecraft:zombie", |game, lp, rx| {
        let (zombie, chicken) = finalized_chicken_jockey(game, lp);
        let zombie_id = zombie.base.id.get();
        assert!(game.insert_spawned_mob(lp, zombie).is_none(), "vetoed");
        assert_eq!(all_of(lp, vt::CHICKEN), [chicken], "the chicken stays live");
        assert!(all_of(lp, vt::ZOMBIE).is_empty());
        assert!(tracked(lp, chicken), "the chicken has a tracker row");
        assert!(!tracked(lp, zombie_id));
        let seen = deliver(game, lp, rx);
        let adds: Vec<Seen> = order(&seen, &[chicken, zombie_id])
            .into_iter()
            .filter(|s| matches!(s, Seen::Add { .. }))
            .collect();
        assert_eq!(adds, [add(chicken)], "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_vetoed_chicken_leaves_its_zombie_tracked_with_no_chicken_packet() {
    use sunrise_sim::store::occupant::ServerOccupant;
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_vetoed_chicken_leaves_its_zombie_tracked_with_no_chicken_packet";
    with_veto(NAME, "minecraft:chicken", |game, lp, rx| {
        let (zombie, chicken) = finalized_chicken_jockey(game, lp);
        assert!(all_of(lp, vt::CHICKEN).is_empty(), "the hook refused it");
        assert!(!tracked(lp, chicken));
        let joined = game
            .insert_spawned_mob(lp, zombie)
            .expect("the zombie joins");
        game.lan_add_joined_batch(lp, &joined.keys);
        let zombie = joined.id;
        assert!(tracked(lp, zombie));
        let key = game.mob_key_by_id(lp, zombie).unwrap();
        let riding = lp.common.lv.store.riding();
        assert!(!riding.is_passenger(ServerOccupant::Entity(key)));
        assert!(!riding.has_passengers(ServerOccupant::Entity(key)));
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, chicken), "{seen:?}");
        let adds: Vec<Seen> = order(&seen, &[zombie])
            .into_iter()
            .filter(|s| matches!(s, Seen::Add { .. }))
            .collect();
        assert_eq!(adds, [add(zombie)], "{seen:?}");
    });
}

/// A mob of `kind` a spawn pass built and has not added, with provisional id `u32::MAX - n` (`EntityType.create`).
fn unadded(
    game: &ServerGame<'_>,
    kind: &str,
    n: u32,
) -> crate::game::server_side::natural_spawning::NewMob {
    let t = game.res.mob_types().get(kind).unwrap().clone();
    let id = mod_api::EntityId::new(u32::MAX - n).unwrap();
    let at = Vec3::new(AT[0], AT[1], AT[2]);
    crate::game::server_side::natural_spawning::NewMob::living(id, t, at, 0.0).unwrap()
}

/// The bodies a finalizeSpawn of `primary` made, with its `rides`, as finalizeSpawn hands them over.
fn made_by(
    primary: &crate::game::server_side::natural_spawning::NewMob,
    bodies: Vec<crate::game::server_side::natural_spawning::NewMob>,
    rides: &[sunrise_sim::mobs::finalize::PendingRide],
) -> Vec<crate::game::server_side::natural_spawning::MadeBody> {
    let created = bodies
        .into_iter()
        .map(|m| (m.base, m.cold, m.mob, m.synced))
        .collect();
    crate::game::server_side::natural_spawning::MadeBody::of(primary.base.id, created, rides)
}

/// `NaturalSpawner`'s adds of `primary` with what its finalizeSpawn made, through the natural admission: the primary's id.
fn admit_natural(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    mut primary: crate::game::server_side::natural_spawning::NewMob,
    bodies: Vec<crate::game::server_side::natural_spawning::NewMob>,
    rides: Vec<sunrise_sim::mobs::finalize::PendingRide>,
) -> (u32, Vec<u32>) {
    let made = made_by(&primary, bodies, &rides);
    primary.rides = rides;
    let spawn = crate::game::server_side::natural_spawning::NaturalSpawn {
        primary,
        made,
        veto_admission: false,
    };
    let first = game.server.next_entity + 1;
    let primary = game.admit_natural_bodies(lp, spawn, &[], &mut Default::default());
    let placed = game.server.natural_admission.take();
    assert!(placed.is_some(), "the primary was offered");
    let made = (first + 1..=game.server.next_entity).collect();
    (primary.get(), made)
}

/// The ids of `vehicle`'s passengers in the riding graph, in seat order.
fn passenger_ids(game: &ServerGame<'_>, lp: &ServerTurn, vehicle: u32) -> Vec<u32> {
    use sunrise_sim::store::occupant::ServerOccupant;
    let key = game.mob_key_by_id(lp, vehicle).unwrap();
    let store = &lp.common.lv.store;
    (store
        .riding()
        .passengers_of(ServerOccupant::Entity(key))
        .iter())
    .filter_map(|o| o.entity_key())
    .filter_map(|key| store.base(key).map(|base| base.id.get()))
    .collect()
}

/// The `AddEntity`s of `ids` the guest received, in order.
fn adds_of(seen: &[Seen], ids: &[u32]) -> Vec<Seen> {
    order(seen, ids)
        .into_iter()
        .filter(|s| matches!(s, Seen::Add { .. }))
        .collect()
}

#[test]
#[ignore = "daily"]
fn a_natural_husk_adds_its_camel_and_parched_before_itself() {
    use sunrise_sim::mobs::finalize::PendingRide;
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let husk = unadded(game, "minecraft:husk", 0);
            let camel = unadded(game, "minecraft:camel_husk", 1);
            let parched = unadded(game, "minecraft:parched", 2);
            let rides = vec![
                PendingRide {
                    rider: husk.base.id.get(),
                    vehicle: camel.base.id.get(),
                },
                PendingRide {
                    rider: parched.base.id.get(),
                    vehicle: camel.base.id.get(),
                },
            ];
            let (husk, made) = admit_natural(game, lp, husk, vec![camel, parched], rides);
            let [camel, parched] = made[..] else {
                panic!("two made bodies: {made:?}")
            };
            assert!(husk < camel && camel < parched, "ids in creation order");
            assert_eq!(
                passenger_ids(game, lp, camel),
                [husk, parched],
                "Husk.finalizeSpawn seats the husk first"
            );
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                adds_of(&seen, &[husk, camel, parched]),
                [add(camel), add(parched), add(husk)],
                "{seen:?}"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_natural_spider_jockey_pairs_the_spider_before_its_skeleton_once() {
    use sunrise_sim::mobs::finalize::PendingRide;
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let spider = unadded(game, "minecraft:spider", 0);
            let skeleton = unadded(game, "minecraft:skeleton", 1);
            let rides = vec![PendingRide {
                rider: skeleton.base.id.get(),
                vehicle: spider.base.id.get(),
            }];
            let (spider, made) = admit_natural(game, lp, spider, vec![skeleton], rides);
            let [skeleton] = made[..] else {
                panic!("one made body: {made:?}")
            };
            assert!(tracked(lp, spider) && tracked(lp, skeleton));
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                adds_of(&seen, &[spider, skeleton]),
                [add(spider), add(skeleton)],
                "{seen:?}"
            );
            let rides = Seen::Passengers {
                vehicle: spider as i32,
                passengers: vec![skeleton as i32],
            };
            assert!(seen.contains(&rides), "{seen:?}");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_spawner_adds_attempt_by_attempt_with_each_mount_before_its_rider() {
    use crate::game::server_side::spawner::Planned;
    use sunrise_sim::mobs::finalize::PendingRide;
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let first = unadded(game, "minecraft:zombie", 0);
            let second = unadded(game, "minecraft:zombie", 1);
            let chicken = unadded(game, "minecraft:chicken", 2);
            let (vehicle, rider) = (chicken.base.id, second.base.id);
            let made = made_by(
                &second,
                vec![chicken],
                &[PendingRide {
                    rider: rider.get(),
                    vehicle: vehicle.get(),
                }],
            );
            let planned = vec![
                Planned::Finalized(Box::new(first), Vec::new()),
                Planned::Finalized(Box::new(second), made),
            ];
            let start = game.server.next_entity;
            let ids = game.add_planned(lp, planned, vec![(vehicle, rider)]);
            let [first, second, chicken] = [start + 1, start + 2, start + 3];
            assert_eq!(ids[&rider].get(), second);
            assert_eq!(ids[&vehicle].get(), chicken);
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                adds_of(&seen, &[first, second, chicken]),
                [add(first), add(chicken), add(second)],
                "{seen:?}"
            );
            let rides = Seen::Passengers {
                vehicle: chicken as i32,
                passengers: vec![second as i32],
            };
            assert!(seen.contains(&rides), "{seen:?}");
        });
    });
}

/// Runs `test` inside a host transaction it commits.
fn committed<R>(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn) -> R,
) -> R {
    game.storage_scope(lp, |game, lp, _| (test(game, lp), true))
}

#[test]
#[ignore = "daily"]
fn a_chicken_vetoed_at_a_committed_transaction_never_reaches_the_guest() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_chicken_vetoed_at_a_committed_transaction_never_reaches_the_guest";
    with_veto(NAME, "minecraft:chicken", |game, lp, rx| {
        let (zombie, chicken) = committed(game, lp, |game, lp| {
            let (zombie, chicken) = finalized_chicken_jockey(game, lp);
            let joined = game
                .insert_spawned_mob(lp, zombie)
                .expect("held, not refused yet");
            game.lan_add_joined_batch(lp, &joined.keys);
            (joined.id, chicken)
        });
        assert!(
            all_of(lp, vt::CHICKEN).is_empty(),
            "the commit's tell refused it"
        );
        assert!(!tracked(lp, chicken));
        assert!(tracked(lp, zombie));
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, chicken), "{seen:?}");
        assert_eq!(adds_of(&seen, &[zombie]), [add(zombie)], "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_zombie_vetoed_at_a_committed_transaction_never_reaches_the_guest() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_zombie_vetoed_at_a_committed_transaction_never_reaches_the_guest";
    with_veto(NAME, "minecraft:zombie", |game, lp, rx| {
        let (zombie, chicken) = committed(game, lp, |game, lp| {
            let (zombie, chicken) = finalized_chicken_jockey(game, lp);
            let joined = game
                .insert_spawned_mob(lp, zombie)
                .expect("held, not refused yet");
            game.lan_add_joined_batch(lp, &joined.keys);
            (joined.id, chicken)
        });
        assert!(
            all_of(lp, vt::ZOMBIE).is_empty(),
            "the commit's tell refused it"
        );
        assert!(!tracked(lp, zombie));
        assert_eq!(all_of(lp, vt::CHICKEN), [chicken], "the chicken stays live");
        assert!(tracked(lp, chicken));
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, zombie), "{seen:?}");
        assert_eq!(adds_of(&seen, &[chicken]), [add(chicken)], "{seen:?}");
    });
}

/// A spider added (`insert_spawned_mob`, then its add point) with a skeleton finalizeSpawn put on it: their ids.
fn spider_jockey(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> (u32, u32) {
    use sunrise_sim::mobs::finalize::PendingRide;
    let mut spider = game
        .create_mob_reason(lp, "minecraft:spider", AT, false, SpawnSite::Raw, None)
        .unwrap();
    let skeleton = game
        .create_mob_reason(lp, "minecraft:skeleton", AT, false, SpawnSite::Raw, None)
        .unwrap();
    let rider = skeleton.base.id.get();
    let key = game.admit_new_mob_with_synced(
        lp,
        skeleton.base,
        skeleton.cold,
        skeleton.mob,
        &skeleton.synced,
    );
    spider.created.push(key);
    spider.rides.push(PendingRide {
        rider,
        vehicle: spider.base.id.get(),
    });
    let joined = game
        .insert_spawned_mob(lp, spider)
        .expect("the spider joins");
    game.lan_add_joined_batch(lp, &joined.keys);
    (joined.id, rider)
}

#[test]
#[ignore = "daily"]
fn a_rider_vetoed_at_a_committed_transaction_never_reaches_the_guest() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_rider_vetoed_at_a_committed_transaction_never_reaches_the_guest";
    with_veto(NAME, "minecraft:skeleton", |game, lp, rx| {
        let (spider, skeleton) = committed(game, lp, spider_jockey);
        assert!(
            all_of(lp, vt::SKELETON).is_empty(),
            "the commit's tell refused it"
        );
        assert!(!tracked(lp, skeleton));
        assert!(tracked(lp, spider));
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, skeleton), "{seen:?}");
        assert_eq!(adds_of(&seen, &[spider]), [add(spider)], "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_rider_vetoed_outside_a_transaction_never_reaches_the_guest() {
    use sunrise_sim::store::occupant::ServerOccupant;
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_rider_vetoed_outside_a_transaction_never_reaches_the_guest";
    with_veto(NAME, "minecraft:skeleton", |game, lp, rx| {
        let (spider, skeleton) = spider_jockey(game, lp);
        assert!(all_of(lp, vt::SKELETON).is_empty(), "its join refused it");
        assert!(tracked(lp, spider));
        let key = game.mob_key_by_id(lp, spider).unwrap();
        let riding = lp.common.lv.store.riding();
        assert!(!riding.has_passengers(ServerOccupant::Entity(key)));
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, skeleton), "{seen:?}");
        assert_eq!(adds_of(&seen, &[spider]), [add(spider)], "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_flush_told_entity_vetoed_at_a_committed_transaction_never_reaches_the_guest() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_flush_told_entity_vetoed_at_a_committed_transaction_never_reaches_the_guest";
    with_veto(NAME, "minecraft:pig", |game, lp, rx| {
        let id = game.server.next_entity + 50;
        committed(game, lp, |game, lp| {
            let pig = put_pig(game, lp, id, AT);
            game.lan_add_joined(lp, pig);
        });
        assert!(
            all_of(lp, vt::PIG).is_empty(),
            "the commit's tell refused it"
        );
        let seen = deliver(game, lp, rx);
        assert!(!named(&seen, id), "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn an_add_point_in_an_aborted_inner_transaction_leaves_the_join_unpaired() {
    const NAME: &str = "game::server_side::lan::join_admission_tests::an_add_point_in_an_aborted_inner_transaction_leaves_the_join_unpaired";
    with_veto(NAME, "minecraft:bat", |game, lp, rx| {
        let joined = committed(game, lp, |game, lp| {
            let joined = game
                .spawn_mob_spawned_joined(lp, "minecraft:pig", AT, SpawnSite::Raw)
                .expect("the pig is held");
            game.storage_scope(lp, |game, lp, _| {
                game.lan_add_joined_batch(lp, &joined.keys);
                ((), false)
            });
            joined
        });
        assert_eq!(all_of(lp, vt::PIG), [joined.id], "the commit kept it");
        assert!(
            !tracked(lp, joined.id),
            "the aborted add point asked for nothing"
        );
        game.lan_add_joined_batch(lp, &joined.keys);
        let seen = deliver(game, lp, rx);
        assert_eq!(adds_of(&seen, &[joined.id]), [add(joined.id)], "{seen:?}");
    });
}

#[test]
#[ignore = "daily"]
fn a_held_rider_pairs_at_its_own_tell_after_an_earlier_independent_join() {
    use crate::game::server_side::{actors::ActorRef, ride_transitions::RideCause};
    const NAME: &str = "game::server_side::lan::join_admission_tests::a_held_rider_pairs_at_its_own_tell_after_an_earlier_independent_join";
    with_veto(NAME, "minecraft:bat", |game, lp, rx| {
        let (vehicle, mob, rider) = committed(game, lp, |game, lp| {
            let vehicle = spawn(game, lp, "minecraft:pig", AT);
            let mob = spawn(game, lp, "minecraft:cow", AT);
            let rider = spawn(game, lp, "minecraft:sheep", AT);
            let actor = |id: u32| ActorRef::Entity(mod_api::EntityId::new(id).unwrap());
            let seated =
                game.start_riding_actor(lp, actor(rider), actor(vehicle), true, RideCause::Load);
            assert!(seated.is_ok());
            (vehicle, mob, rider)
        });
        assert_eq!(passenger_ids(game, lp, vehicle), [rider]);
        let seen = deliver(game, lp, rx);
        assert_eq!(
            adds_of(&seen, &[vehicle, mob, rider]),
            [add(vehicle), add(mob), add(rider)],
            "{seen:?}"
        );
    });
}

/// A template-declared mod mob and a mod thrown projectile reach a watching guest as `AddEntity` of their own registry type, with the mob's pairing data after it.
#[test]
#[ignore = "daily"]
fn a_template_mod_mob_and_a_mod_thrown_projectile_are_paired_under_their_own_types() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_template_mod_mob_and_a_mod_thrown_projectile_are_paired_under_their_own_types"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_MOD_TRACK_ADMISSION_CASE",
        &["admission"],
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = ruby_types_root(
        dir.path(),
        &[
            ("hound", r#"{"template":"minecraft:villager"}"#),
            (
                "bolt",
                r#"{"template":"minecraft:snowball","item":"ruby:gem","damage":2}"#,
            ),
        ],
    );
    with_game_at(root, |game| {
        game.with_turn(|game, lp| {
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            let rx = rig(game, lp);
            summon(game, lp, "summon ruby:hound 1.5 70 1.5");
            summon(game, lp, "summon ruby:bolt 1.5 70 1.5");
            let key = |id| mod_api::__private::resolved_entity_type_key(id).unwrap();
            let (hound, bolt) = (mob_of(lp, key("ruby:hound")), mob_of(lp, key("ruby:bolt")));
            let seen = deliver(game, lp, &rx);
            assert!(tracked(lp, hound) && tracked(lp, bolt), "{seen:?}");
            let sync = game.server.lan.as_ref().unwrap().hub.sync().clone();
            let vanilla = vt::VANILLA_NAMES.len() as i32;
            let hound_wire = sync.id("minecraft:entity_type", "ruby:hound").unwrap();
            let bolt_wire = sync.id("minecraft:entity_type", "ruby:bolt").unwrap();
            assert!(
                hound_wire >= vanilla && bolt_wire >= vanilla,
                "mod types are past vanilla's {vanilla}: hound={hound_wire}, bolt={bolt_wire}"
            );
            assert_ne!(
                hound_wire, bolt_wire,
                "each mod type has its own registry id"
            );
            for (id, expected, name) in [
                (hound, hound_wire, "ruby:hound"),
                (bolt, bolt_wire, "ruby:bolt"),
            ] {
                let Some(Seen::Add { kind, .. }) = pair_of(&seen, id).first().cloned() else {
                    unreachable!("pair_of starts at the add")
                };
                assert_eq!(
                    kind, expected,
                    "{name} ({id}) replicates under its own registry id"
                );
            }
        });
    });
}
