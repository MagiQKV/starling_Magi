//! Reading and writing inventory slots against real LAN guests through the public player handle.

use crate::game::native_guest_turn_tests::with_guests;
use crate::game::server_side::{ServerAt, ServerAtRef};
use mod_api::{
    Host, HostTransaction, InventoryView, ItemStack, PlayerDataRefusal, PlayerRef, ServerHost,
    StackWriteError, TransactionError,
};

type Game<'g> = crate::game::ServerGame<'g>;
type Turn = crate::game::server_side::ServerTurn;

fn at<'a, 'g>(game: &'a mut Game<'g>, lp: &'a mut Turn) -> ServerAt<'a, 'g> {
    ServerAt { g: game, lp }
}

fn at_ref<'a, 'g>(game: &'a Game<'g>, lp: &'a Turn) -> ServerAtRef<'a, 'g> {
    ServerAtRef { g: game, lp }
}

fn players(game: &Game<'_>, lp: &Turn) -> Vec<PlayerRef> {
    mod_api::Players::server_players(&at_ref(game, lp))
}

fn api_item(game: &Game<'_>, lp: &Turn, snbt: &str) -> Option<ItemStack> {
    let host: &dyn Host = &at_ref(game, lp);
    host.item_from_snbt(snbt)
}

fn stack(game: &Game<'_>, lp: &Turn, snbt: &str) -> ItemStack {
    api_item(game, lp, snbt).unwrap_or_else(|| panic!("{snbt}"))
}

fn guest<'a>(
    game: &'a crate::game::ServerGame<'_>,
    conn: u32,
) -> &'a sunrise_sim::lan::guest::Guest {
    game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap()
}

fn items<'a>(
    game: &'a crate::game::ServerGame<'_>,
    conn: u32,
) -> sunrise_sim::lan::PlayerPartsRef<'a> {
    let key = guest(game, conn).player;
    game.server.players.get(key).unwrap().view()
}

// Rollback checks need an owned copy across the intervening write.
fn snapshot(view: InventoryView<'_>) -> Vec<(u32, ItemStack)> {
    view.iter()
        .map(|(slot, stack)| (slot, stack.project().unwrap()))
        .collect()
}

const BLADE: &str = r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":5,"minecraft:custom_name":"Blade","minecraft:custom_data":{husksync:1b}}}"#;

/// Slots go by `Inventory`'s numbers both ways, out of the player's turn and in it; the
/// inventory menu has the changed slots left to send, and a stack with components comes back
/// as it went in.
#[test]
#[ignore = "daily"]
fn inventory_slots_are_read_and_written_by_vanillas_numbers() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let (a, b) = {
                let players = players(game, lp);
                (players[0], players[1])
            };
            let blade = stack(game, lp, BLADE);
            let boots = stack(game, lp, r#"{id:"minecraft:iron_boots",count:1}"#);
            let shield = stack(game, lp, r#"{id:"minecraft:shield",count:1}"#);
            let body = stack(game, lp, r#"{id:"minecraft:iron_horse_armor",count:1}"#);
            let saddle = stack(game, lp, r#"{id:"minecraft:saddle",count:1}"#);
            assert_eq!(
                b.with_inventory(&at_ref(game, lp), |view| view.iter().next().is_none()),
                Some(true)
            );
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 8, Some(blade.clone())),
                Ok(())
            );
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 36, Some(boots.clone())),
                Ok(())
            );
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 40, Some(shield.clone())),
                Ok(())
            );
            let g = guest(game, 13);
            let record = items(game, 13);
            assert_eq!(
                record.items.inventory[8].as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:diamond_sword")
            );
            assert_eq!(
                record.items.armor[3].as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:iron_boots"),
                "36 is the feet"
            );
            assert_eq!(
                record.items.offhand.as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:shield")
            );
            // The inventory menu's hotbar 8 is slot 44, feet 8, off hand 45: unsent yet.
            for menu in [44, 8, 45] {
                assert_ne!(
                    record.menu_slot(menu),
                    g.menu_sent[menu],
                    "menu slot {menu}"
                );
            }
            // Seed extra slots directly, independently of the API's numbered setter.
            {
                use sunrise_items::equipment::{BODY, SADDLE};
                use sunrise_items::items::ItemStack as EngineStack;

                let key = guest(game, 13).player;
                let record = game.server.players.get_mut(key).unwrap().parts();
                record.items.inventory[35] = Some(EngineStack::new("minecraft:stone", 12));
                record.items.equipment.set(
                    BODY,
                    Some(EngineStack::new("minecraft:iron_horse_armor", 1)),
                );
                record
                    .items
                    .equipment
                    .set(SADDLE, Some(EngineStack::new("minecraft:saddle", 1)));
            }

            b.with_inventory(&at_ref(game, lp), |view| {
                assert_eq!(
                    view.iter().map(|(slot, _)| slot).collect::<Vec<_>>(),
                    [8, 35, 36, 40, 41, 42],
                );
                for slot in [0, 7, 9, 37, 38, 39, 43, u32::MAX] {
                    assert!(view.get(slot).is_none(), "slot {slot}");
                }
                let named_blade = view.get(8).unwrap();
                assert_eq!(
                    (
                        named_blade.item(),
                        named_blade.count(),
                        named_blade.damage_component()
                    ),
                    (blade.item(), 1, Some(5))
                );
                assert_eq!(
                    named_blade.project().as_ref(),
                    Some(&blade),
                    "damage, name and custom data survive the round trip"
                );
                let main = view.get(35).unwrap();
                assert_eq!(
                    (main.item(), main.count()),
                    (mod_api::__private::item_key("minecraft:stone").unwrap(), 12)
                );
                for (slot, expected) in [(36, &boots), (40, &shield), (41, &body), (42, &saddle)] {
                    assert_eq!(view.get(slot).unwrap().item(), expected.item());
                }
            })
            .unwrap();

            // A swapped-in acting guest and a parked guest are both reachable.
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(
                    a.set_inventory_slot(&mut at(game, lp), 39, Some(blade.clone())),
                    Ok(())
                );
                assert_eq!(
                    a.with_inventory(&at_ref(game, lp), snapshot),
                    Some(vec![(39, blade.clone())])
                );
                assert_eq!(b.set_inventory_slot(&mut at(game, lp), 8, None), Ok(()));
            })
            .unwrap();
            assert_eq!(items(game, 13).items.inventory[8], None);
            assert_eq!(
                a.with_inventory(&at_ref(game, lp), snapshot),
                Some(vec![(39, blade)]),
                "39 is the head"
            );
        });
    });
}

/// Each refusal has its own name and writes nothing: a slot past 42 (never a panic), a stack
/// the item does not allow, and a handle whose player has left.
#[test]
#[ignore = "daily"]
fn each_inventory_refusal_has_its_own_name_and_writes_nothing() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let b = players(game, lp)[1];
            let rock = stack(game, lp, r#"{id:"minecraft:stone",count:1}"#);
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 43, Some(rock.clone())),
                Err(PlayerDataRefusal::SlotOutOfRange { slot: 43, last: 42 })
            );
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), u32::MAX, None),
                Err(PlayerDataRefusal::SlotOutOfRange {
                    slot: u32::MAX,
                    last: 42
                })
            );
            let mut too_many = rock.clone();
            too_many.set_count(65).unwrap();
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 0, Some(too_many)),
                Err(PlayerDataRefusal::Stack(StackWriteError::CountExceeded {
                    maximum: 64
                }))
            );
            assert_eq!(
                b.with_inventory(&at_ref(game, lp), |view| view.iter().next().is_none()),
                Some(true)
            );
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .player;
            let mut body = game.server.players.get_mut(key).unwrap().body_parts();
            body.death.dead = true;
            body.body.set_health(0.0);
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 40, Some(rock.clone())),
                Ok(())
            );
            assert_eq!(
                items(game, 13)
                    .items
                    .offhand
                    .as_ref()
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:stone"
            );
            let index = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .connection_index(13)
                .unwrap();
            let lan = game.server.lan.as_mut().unwrap();
            lan.hub.guests.remove(index, &mut game.server.players);
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 0, Some(rock)),
                Err(PlayerDataRefusal::Stale)
            );
            assert_eq!(b.with_inventory(&at_ref(game, lp), |_| ()), None);
        });
    });
}

/// A stack written to a slot the open inventory menu shows replaces the old one in that
/// menu slot, and clicking the slot picks up the new stack: no stale copy of the old one.
#[test]
#[ignore = "daily"]
fn a_written_slot_is_what_the_open_inventory_menu_shows_and_clicks() {
    use sunrise_protocol::packets::play::{ContainerClick, Serverbound};
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let b = players(game, lp)[1];
            let old = stack(game, lp, r#"{id:"minecraft:stone",count:5}"#);
            let new = stack(game, lp, BLADE);
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 8, Some(old)),
                Ok(())
            );
            assert_eq!(
                b.set_inventory_slot(&mut at(game, lp), 8, Some(new)),
                Ok(())
            );
            // The inventory menu's hotbar 8 is menu slot 44.
            let shown = items(game, 13).menu_slot(44).unwrap();
            assert_eq!(shown.item.as_ref(), "minecraft:diamond_sword");
            assert_eq!(shown.count, 1);
            game.lan_guest_packet(
                lp,
                13,
                Serverbound::ContainerClick(ContainerClick {
                    container: 0,
                    state: 0,
                    slot: 44,
                    button: 0,
                    input: 0,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
            let record = items(game, 13);
            assert_eq!(
                record.items.carried,
                &Some(shown),
                "the click picked up the written stack"
            );
            assert_eq!(record.menu_slot(44), None);
            assert_eq!(record.items.inventory[8], None, "the old stack is gone");
        });
    });
}

#[test]
#[ignore = "daily"]
fn inventory_write_aborts() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let player = players(game, lp)[1];
            let new = stack(game, lp, r#"{id:"minecraft:iron_boots",count:1}"#);
            let old = stack(game, lp, r#"{id:"minecraft:stone",count:64}"#);
            player
                .set_inventory_slot(&mut at(game, lp), 36, Some(old))
                .unwrap();
            let before = player.with_inventory(&at_ref(game, lp), snapshot).unwrap();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player.set_inventory_slot(host, 36, Some(new)).unwrap();
                Err(())
            });
            assert_eq!(
                player.with_inventory(&at_ref(game, lp), snapshot),
                Some(before)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn ender_write_aborts() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let player = players(game, lp)[1];
            let new = stack(game, lp, r#"{id:"minecraft:iron_boots",count:1}"#);
            let old = stack(game, lp, r#"{id:"minecraft:stone",count:64}"#);
            player
                .set_ender_chest_slot(&mut at(game, lp), 0, Some(old))
                .unwrap();
            let before = player
                .with_ender_chest(&at_ref(game, lp), snapshot)
                .unwrap();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player.set_ender_chest_slot(host, 0, Some(new)).unwrap();
                Err(())
            });
            assert_eq!(
                player.with_ender_chest(&at_ref(game, lp), snapshot),
                Some(before)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn data_write_aborts() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            use mod_api::{Compound, JavaString, Tag};
            let players = players(game, lp);
            let (missing, player) = (players[0], players[1]);
            let key = JavaString::from("old");
            let old = Tag::Int(7);
            player
                .set_persistent_data_key(&mut at(game, lp), &key, Some(&old))
                .unwrap();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player.set_persistent_data_key(host, &key, None).unwrap();
                missing
                    .set_persistent_data_key(host, &key, Some(&old))
                    .unwrap();
                assert_eq!(player.persistent_data(host), Some(&Compound::new()));
                assert_eq!(missing.persistent_data(host).unwrap().get(&key), Some(&old));
                Err(())
            });
            assert_eq!(
                player.persistent_data(&at_ref(game, lp)),
                Some(&Compound::from([(key, old)]))
            );
            assert_eq!(missing.persistent_data(&at_ref(game, lp)), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn give_write_aborts() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let player = players(game, lp)[1];
            let new = stack(game, lp, r#"{id:"minecraft:iron_boots",count:1}"#);
            let old = stack(game, lp, r#"{id:"minecraft:stone",count:64}"#);
            // An empty destination exercises rollback of a successful insertion, not only
            // suppression of the overflow drop from a completely full inventory.
            assert_eq!(
                player.with_inventory(&at_ref(game, lp), |view| view.iter().next().is_none()),
                Some(true)
            );
            let drops = lp.common.lv.bodies.items.iter().len();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player.give_stack(host, new.clone()).unwrap();
                assert_eq!(
                    player.with_inventory(host, snapshot),
                    Some(vec![(0, new.clone())])
                );
                Err(())
            });
            assert_eq!(
                player.with_inventory(&at_ref(game, lp), |view| view.iter().next().is_none()),
                Some(true)
            );
            assert_eq!(lp.common.lv.bodies.items.iter().len(), drops);
            for slot in 0..36 {
                player
                    .set_inventory_slot(&mut at(game, lp), slot, Some(old.clone()))
                    .unwrap();
            }
            let before = player.with_inventory(&at_ref(game, lp), snapshot).unwrap();
            let drops = lp.common.lv.bodies.items.iter().len();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player.give_stack(host, new).unwrap();
                Err(())
            });
            assert_eq!(
                player.with_inventory(&at_ref(game, lp), snapshot),
                Some(before)
            );
            assert_eq!(lp.common.lv.bodies.items.iter().len(), drops);
        });
    });
}

#[test]
#[ignore = "daily"]
fn equipment_effects_wait_for_root() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let player = players(game, lp)[1];
            let new = stack(game, lp, r#"{id:"minecraft:iron_boots",count:1}"#);
            game.start_audio_capture();
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                host.transaction(|host, _| {
                    player
                        .set_inventory_slot(host, 36, Some(new.clone()))
                        .unwrap();
                    Ok::<(), ()>(())
                })
                .unwrap();
                Err(())
            });
            assert!(game.server.pending_sounds.is_empty());
            let inner = stack(game, lp, r#"{id:"minecraft:diamond_helmet",count:1}"#);
            let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut host_at = at(game, lp);
                let host: &mut dyn ServerHost = &mut host_at;
                player
                    .set_inventory_slot(host, 36, Some(new.clone()))
                    .unwrap();
                let outer = player.with_inventory(host, snapshot).unwrap();
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    player.set_inventory_slot(host, 39, Some(inner)).unwrap();
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(player.with_inventory(host, snapshot), Some(outer));
                Ok(())
            });
            assert_eq!(
                player.with_inventory(&at_ref(game, lp), snapshot),
                Some(vec![(36, new)])
            );
            assert_eq!(game.server.pending_sounds.len(), 1);
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
