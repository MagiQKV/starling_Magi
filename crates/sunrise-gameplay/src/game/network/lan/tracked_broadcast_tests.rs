//! `sendToTrackingPlayers` of store entities on the tracker stream: what a watching guest receives, in order, around their pairings and removals.
use std::sync::mpsc;

use mod_api::__private::entity_types as vt;
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
use sunrise_sim::lan::Out;
use sunrise_sim::store::key::EntityKey;

use super::join_admission_tests::{
    Seen, add, deliver, discard, event, load_column, mob_of, order, remove, rig, seen, spawn,
    summon, tracked,
};
use crate::game::ServerGame;
use crate::game::native_entity_refs::tests::with_resident_game;
use crate::game::server_side::ServerTurn;
use crate::game::server_side::lan_entities::live_store_entity;
use crate::game::server_side::living_attributes::EquipmentChanges;

/// Where the tests spawn: inside the guest's sent chunks.
const AT: [f64; 3] = [1.5, 70.0, 1.5];

/// `LivingEntity.breakItem`'s main-hand break event.
const MAIN_HAND_BREAK: i8 = 47;

/// `LivingEntity.handleDamageEvent`'s hurt flash, emitted through the journaled `broadcastEntityEvent`.
const HURT: i8 = 2;

const SWORD: &str = "minecraft:iron_sword";

fn key_of(lp: &ServerTurn, id: u32) -> EntityKey {
    live_store_entity(lp, id).unwrap_or_else(|| panic!("entity {id} is a live store entity"))
}

/// The guest's adds, transient blocks and removals of `id`, in order.
fn transient_trace(rx: &mpsc::Receiver<Out>, id: u32) -> Vec<&'static str> {
    let mut out = Vec::new();
    for packet in rx.try_iter() {
        let bodies = match packet {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(reason) => panic!("the guest was disconnected: {reason:?}"),
        };
        for body in bodies {
            let mut reader = Reader::new(&body);
            let packet_id = reader.varint().unwrap();
            match Clientbound::decode(packet_id, reader.rest()).unwrap() {
                Clientbound::AddEntity(p) if p.id == id as i32 => out.push("add"),
                Clientbound::AddTransientBlock(_) => out.push("transient"),
                Clientbound::RemoveEntities(p) if p.ids.contains(&(id as i32)) => {
                    out.push("remove")
                }
                _ => {}
            }
        }
    }
    out
}

/// Every event and equipment packet about `id`, pairing bodies included.
fn about(seen: &[Seen], id: u32) -> Vec<Seen> {
    let id = id as i32;
    seen.iter()
        .filter(|s| match s {
            Seen::Event { id: of, .. } | Seen::Equipment { id: of, .. } => *of == id,
            _ => false,
        })
        .cloned()
        .collect()
}

/// One `detectEquipmentUpdates` broadcast pass with `key` counted as ticked.
fn broadcast_equipment(game: &mut ServerGame<'_>, lp: &mut ServerTurn, key: EntityKey) {
    let pass = lp.lv.tick_pass;
    lp.common.lv.bodies.mark_ticked(key, pass);
    game.broadcast_living_equipment_changes(lp);
}

fn set_slot(lp: &mut ServerTurn, key: EntityKey, slot: EquipmentSlot, item: Option<&str>) {
    let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
    mob.extra
        .set_slot_stack(slot as usize, item.map(|id| ItemStack::new(id, 1)));
}

#[test]
#[ignore = "daily"]
fn an_equipment_break_on_a_committed_pending_pair_lands_between_pair_and_unpair() {
    for commit in [true, false] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                let pig = spawn(game, lp, "minecraft:pig", AT);
                let cow = game.storage_scope(lp, |game, lp, _| {
                    let cow = spawn(game, lp, "minecraft:cow", AT);
                    for id in [pig, cow] {
                        let entity = game.entity(lp, id).unwrap();
                        assert!(game.broadcast_entity_event_immediate(
                            lp,
                            entity,
                            MAIN_HAND_BREAK as u8
                        ));
                    }
                    (cow, commit)
                });
                discard(game, lp, pig);
                let seen = deliver(game, lp, &rx);
                let expected = if commit {
                    vec![
                        add(pig),
                        add(cow),
                        event(pig, MAIN_HAND_BREAK),
                        event(cow, MAIN_HAND_BREAK),
                        remove(pig),
                    ]
                } else {
                    vec![add(pig), event(pig, MAIN_HAND_BREAK), remove(pig)]
                };
                assert_eq!(order(&seen, &[pig, cow]), expected, "commit: {commit}");
                assert!(!tracked(lp, pig));
            });
        });
    }
}

/// Emits a journaled hurt event, then an unjournaled equipment break, on the already-paired `pig` inside one transaction.
fn hurt_then_break_in_a_scope(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    pig: u32,
    commit: bool,
) {
    game.storage_scope(lp, |game, lp, _| {
        let entity = game.entity(lp, pig).unwrap();
        assert!(game.entity_broadcast_event(lp, entity, HURT as u8));
        assert!(game.broadcast_entity_event_immediate(lp, entity, MAIN_HAND_BREAK as u8));
        ((), commit)
    });
}

#[test]
#[ignore = "daily"]
fn a_journaled_event_before_an_unjournaled_break_keeps_its_place_on_commit() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let pig = spawn(game, lp, "minecraft:pig", AT);
            deliver(game, lp, &rx);
            hurt_then_break_in_a_scope(game, lp, pig, true);
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                order(&seen, &[pig]),
                [event(pig, HURT), event(pig, MAIN_HAND_BREAK)]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_abort_drops_the_journaled_event_and_keeps_the_unjournaled_break() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let pig = spawn(game, lp, "minecraft:pig", AT);
            deliver(game, lp, &rx);
            hurt_then_break_in_a_scope(game, lp, pig, false);
            let seen = deliver(game, lp, &rx);
            assert_eq!(order(&seen, &[pig]), [event(pig, MAIN_HAND_BREAK)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_inner_abort_keeps_a_break_to_a_viewer_the_outer_scope_paired() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let cow = game.storage_scope(lp, |game, lp, _| {
                let cow = spawn(game, lp, "minecraft:cow", AT);
                game.storage_scope(lp, |game, lp, _| {
                    let entity = game.entity(lp, cow).unwrap();
                    assert!(game.entity_broadcast_event(lp, entity, HURT as u8));
                    assert_eq!(lp.common.lv.store.journal().depth(), 2);
                    assert!(game.broadcast_entity_event_immediate(
                        lp,
                        entity,
                        MAIN_HAND_BREAK as u8
                    ));
                    ((), false)
                });
                let entity = game.entity(lp, cow).unwrap();
                assert!(game.entity_broadcast_event(lp, entity, HURT as u8));
                (cow, true)
            });
            let seen = deliver(game, lp, &rx);
            assert_eq!(
                order(&seen, &[cow]),
                [add(cow), event(cow, MAIN_HAND_BREAK), event(cow, HURT)]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_falling_blocks_transient_block_reaches_its_trackers_before_its_removal() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            load_column(lp, AT);
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let sand = registry.default_state("minecraft:sand").unwrap();
            lp.common.lv.world.set(1, 69, 1, stone).unwrap();
            let damage = sunrise_sim::falling_block::Damage::falling("minecraft:sand");
            let at = Vec3::new(AT[0], AT[1], AT[2]);
            let id = game
                .spawn_falling_block_entity(lp, sand, at, Vec3::ZERO, true, damage)
                .unwrap();
            let key = key_of(lp, id);
            let block = lp.common.lv.bodies.falling.get(key).cloned().unwrap();
            assert!(
                game.finish_falling_block(lp, key, block, [1, 70, 1])
                    .is_none(),
                "the block lands and places"
            );
            game.discard_falling(lp, key, id);
            assert!(game.lan_deliver_arrivals(lp));
            assert_eq!(transient_trace(&rx, id), ["add", "transient", "remove"]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_rocket_explosion_event_precedes_the_rockets_removal() {
    for paired_earlier in [false, true] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rx = rig(game, lp);
                summon(game, lp, "summon minecraft:firework_rocket 1.5 70 1.5");
                let id = mob_of(lp, vt::FIREWORK_ROCKET);
                if paired_earlier {
                    deliver(game, lp, &rx);
                }
                let key = key_of(lp, id);
                let rocket = lp.common.lv.bodies.rockets.get(key).cloned().unwrap();
                let pos = lp.common.lv.store.base(key).unwrap().position();
                game.explode_rocket(lp, (id, pos), &rocket);
                game.discard_rocket(lp, key);
                let seen = deliver(game, lp, &rx);
                let mut expected = if paired_earlier {
                    Vec::new()
                } else {
                    vec![add(id)]
                };
                expected.extend([event(id, 17), remove(id)]);
                assert_eq!(
                    order(&seen, &[id]),
                    expected,
                    "paired earlier: {paired_earlier}"
                );
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_mob_death_event_rides_the_stream_after_its_pairing() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let pig = spawn(game, lp, "minecraft:pig", AT);
            let living = game.living(lp, game.entity(lp, pig).unwrap()).unwrap();
            assert!(game.living_set_health(lp, living, 0.0));
            game.lan_flush_effects(lp);
            assert!(
                order(&seen(&rx), &[pig]).is_empty(),
                "nothing reaches the guest before the delivery point"
            );
            let seen = deliver(game, lp, &rx);
            assert_eq!(order(&seen, &[pig]), [add(pig), event(pig, 3)]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_equipment_and_hand_swap_ride_the_stream() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let zombie = spawn(game, lp, "minecraft:zombie", AT);
            let key = key_of(lp, zombie);
            for slot in EquipmentSlot::ALL {
                set_slot(lp, key, slot, None);
            }
            broadcast_equipment(game, lp, key);
            set_slot(lp, key, EquipmentSlot::MainHand, Some(SWORD));
            broadcast_equipment(game, lp, key);
            deliver(game, lp, &rx);
            set_slot(lp, key, EquipmentSlot::MainHand, None);
            set_slot(lp, key, EquipmentSlot::OffHand, Some(SWORD));
            set_slot(lp, key, EquipmentSlot::Head, Some("minecraft:iron_helmet"));
            broadcast_equipment(game, lp, key);
            assert!(
                about(&seen(&rx), zombie).is_empty(),
                "nothing reaches the guest before the delivery point"
            );
            let seen = deliver(game, lp, &rx);
            let got = about(&seen, zombie);
            assert!(
                matches!(
                    got.as_slice(),
                    [Seen::Event { event: 55, .. }, Seen::Equipment { slots, .. }]
                        if slots.len() == 1
                            && slots[0].0 == EquipmentSlot::Head as u8
                            && slots[0].1.is_some()
                ),
                "{got:?}"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guests_own_equipment_change_keeps_the_hub_path() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let rx = rig(game, lp);
            let pig = spawn(game, lp, "minecraft:pig", AT);
            deliver(game, lp, &rx);
            let sword = Some(ItemStack::new("minecraft:iron_sword", 1));
            let helmet = Some(ItemStack::new("minecraft:iron_helmet", 1));
            let mut changes = EquipmentChanges::default();
            changes.record(EquipmentSlot::MainHand, sword.clone(), None);
            changes.record(EquipmentSlot::OffHand, None, sword);
            changes.record(EquipmentSlot::Head, None, helmet);
            let stream_before = lp.common.lv.store.tracker_stream().len();
            let level = lp.lv.hub_level();
            let host = game.server.lan.as_mut().unwrap();
            changes.send(&mut host.hub, level, pig as i32);
            assert_eq!(
                lp.common.lv.store.tracker_stream().len(),
                stream_before,
                "the hub path never enters the tracker stream"
            );
            let got = about(&seen(&rx), pig);
            assert!(
                matches!(
                    got.as_slice(),
                    [Seen::Event { event: 55, .. }, Seen::Equipment { slots, .. }]
                        if slots.len() == 1 && slots[0].0 == EquipmentSlot::Head as u8
                ),
                "{got:?}"
            );
        });
    });
}
