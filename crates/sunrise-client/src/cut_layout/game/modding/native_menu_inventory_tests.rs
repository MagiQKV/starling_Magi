use super::native_guest_turn_tests::with_guests;
use mod_api::__private::game::Fields;
use mod_api::{HostTransaction, ItemPlace, ServerHost, TransactionError};
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_sim::lan::playerdata;

struct Listener;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Listener {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.menu_part("minecraft:generic_9x1", InventoryPart);
    }
}

struct InventoryPart;
#[mod_api::sunrise_part]
impl mod_api::MenuPart for InventoryPart {
    fn menu_clicked(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::MenuClickedEvent<'_>,
    ) -> mod_api::Flow {
        assert_eq!(event.uuid, 12);
        assert_eq!(
            ItemPlace::PlayerSlot {
                player: event.uuid,
                slot: 9
            }
            .with_stack(host, |stack| stack.count())
            .unwrap(),
            10
        );
        assert_eq!(
            ItemPlace::PlayerHand {
                player: event.uuid,
                hand: mod_api::Hand::Main
            }
            .with_stack(host, |stack| stack.count())
            .unwrap(),
            3
        );
        let menu = host
            .player(event.uuid)
            .unwrap()
            .container_menu(host)
            .unwrap();
        let stone = mod_api::ItemResource::of(
            &ItemStack::new("minecraft:stone", 1).try_into_api().unwrap(),
        );
        let dirt =
            mod_api::ItemResource::of(&ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap());
        let pearl = mod_api::ItemResource::of(
            &ItemStack::new("minecraft:ender_pearl", 1)
                .try_into_api()
                .unwrap(),
        );
        let take = ItemPlace::MenuSlot { menu, slot: 9 };
        let give = ItemPlace::MenuSlot { menu, slot: 10 };
        let partial = ItemPlace::MenuSlot { menu, slot: 11 };
        host.transaction(|host, tx| {
            assert_eq!(take.extract(host, tx, &stone, 4), Ok(4));
            assert_eq!(give.insert(host, tx, &dirt, 5), Ok(5));
            assert_eq!(partial.insert(host, tx, &pearl, 10), Ok(4));
            Ok::<_, ()>(())
        })
        .unwrap();
        mod_api::Flow::Cancel
    }
}

fn click(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    window: i32,
) {
    use sunrise_protocol::packets::play::{ContainerClick, Serverbound};
    game.lan_guest_packet(
        lp,
        12,
        Serverbound::ContainerClick(ContainerClick {
            container: window,
            state: 0,
            slot: 9,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        }),
    );
}

fn exercise(reopen: bool) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("inventory", Box::new(Listener))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_guests(|game| {
            game.with_turn(|game, lp| {
                let root = tempfile::tempdir().unwrap();
                let players = &mut game.server.players;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        let (record, attachments) =
                            players.record_and_attachments_mut(g.player).unwrap();
                        record.common.inventory[0] = Some(ItemStack::new("minecraft:stone", 3));
                        record.common.inventory[9] = Some(ItemStack::new("minecraft:stone", 10));
                        record.common.inventory[11] =
                            Some(ItemStack::new("minecraft:ender_pearl", 12));
                        if reopen {
                            let mut level = sunrise_sim::save::Level {
                                player_uuid: Some(playerdata::uuid_ints(g.uuid)),
                                ..Default::default()
                            };
                            playerdata::store(
                                g,
                                record.view(),
                                record.body_view(),
                                record.progress_view(attachments),
                                record.mode_view(),
                                &mut level,
                                None,
                            );
                            level.write(root.path(), &Default::default()).unwrap();
                            playerdata::save_now(
                                g,
                                record.view(),
                                record.body_view(),
                                record.progress_view(attachments),
                                record.mode_view(),
                                root.path(),
                                &Default::default(),
                            )
                            .unwrap();
                            record.common.inventory.fill(None);
                            let reopened = sunrise_sim::save::Level::read(root.path()).unwrap();
                            let (parts, mut body, mut progress, mode) = record.all(attachments);
                            assert!(playerdata::load_owner(
                                g,
                                parts,
                                &mut body,
                                &mut progress,
                                mode,
                                root.path(),
                                Some(&reopened)
                            ));
                            assert_eq!(g.uuid, 12);
                        }
                    })
                    .unwrap();
                let window = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .open_native_menu(
                        12,
                        1,
                        Tag::String("inventory".into()),
                        vec![None; 9],
                        &mut game.server.players,
                    )
                    .unwrap();
                let player = game.player(lp, 12).unwrap();
                let menu = player
                    .container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    })
                    .unwrap();
                let stone = mod_api::ItemResource::of(
                    &ItemStack::new("minecraft:stone", 1).try_into_api().unwrap(),
                );
                let dirt = mod_api::ItemResource::of(
                    &ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap(),
                );
                let take = ItemPlace::MenuSlot { menu, slot: 9 };
                let give = ItemPlace::MenuSlot { menu, slot: 10 };
                let partial = ItemPlace::MenuSlot { menu, slot: 11 };
                // The hook runs without a guest swapped in; use that same Host state.
                assert!(game.server.players.actor_conn().is_none());
                let hand = ItemPlace::PlayerHand {
                    player: 12,
                    hand: mod_api::Hand::Main,
                };
                assert_eq!(
                    hand.with_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |stack| stack.count()
                    )
                    .unwrap(),
                    3
                );
                let direct = ItemPlace::PlayerSlot {
                    player: 12,
                    slot: 9,
                };
                assert_eq!(
                    direct
                        .with_stack(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            |stack| stack.count()
                        )
                        .unwrap(),
                    10
                );
                let foreign_player = mod_api::__private::game::player_ref(
                    player.epoch(),
                    mod_api::PlayerRecord::new(13).unwrap(),
                    player.uuid(),
                );
                let foreign = mod_api::__private::game::menu_ref(
                    foreign_player,
                    window,
                    menu.fields().generation,
                );
                let foreign = ItemPlace::MenuSlot {
                    menu: foreign,
                    slot: 9,
                };
                (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, tx| {
                        assert_eq!(foreign.extract(host, tx, &stone, 4), Ok(0));
                        assert_eq!(foreign.insert(host, tx, &dirt, 5), Ok(0));
                        Ok::<_, ()>(())
                    })
                    .unwrap();
                click(game, lp, window);
                assert_eq!(
                    take.with_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |stack| stack.count()
                    )
                    .unwrap(),
                    6
                );
                assert_eq!(
                    give.with_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |stack| stack.count()
                    )
                    .unwrap(),
                    5
                );
                assert_eq!(
                    partial
                        .with_stack(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            |stack| stack.count()
                        )
                        .unwrap(),
                    16
                );
                let aborted: Result<(), mod_api::TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(give.insert(host, tx, &dirt, 3), Ok(3));
                            Err(())
                        });
                assert!(aborted.is_err());
                assert_eq!(
                    give.with_stack(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |stack| stack.count()
                    )
                    .unwrap(),
                    5
                );
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .open_native_menu(
                        12,
                        1,
                        Tag::String("replacement".into()),
                        vec![None; 9],
                        &mut game.server.players,
                    )
                    .unwrap();
                (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, tx| {
                        assert_eq!(take.extract(host, tx, &stone, 4), Ok(0));
                        assert_eq!(give.insert(host, tx, &dirt, 5), Ok(0));
                        Ok::<_, ()>(())
                    })
                    .unwrap();
                assert_ne!(
                    player
                        .container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                        .container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                    Some(window)
                );
                assert_eq!(
                    direct
                        .with_stack(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            |stack| stack.count()
                        )
                        .unwrap(),
                    6
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn menu_player_inventory_transactions() {
    exercise(false);
}

#[test]
#[ignore = "daily"]
fn menu_player_inventory_after_world_save_reload() {
    exercise(true);
}

/// #2671: single player, where the world's owner is also a guest of the server thread.
mod owner {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// Each extract and insert the hook made, then the amounts read after.
        static SEEN: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }

    struct Owner;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Owner {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.menu_part("minecraft:generic_9x5", OwnerPart);
        }
    }

    struct OwnerPart;
    #[mod_api::sunrise_part]
    impl mod_api::MenuPart for OwnerPart {
        fn menu_clicked(
            &self,
            host: &mut dyn ServerHost,
            event: &mut mod_api::MenuClickedEvent<'_>,
        ) -> mod_api::Flow {
            let menu = host
                .player(event.uuid)
                .unwrap()
                .container_menu(host)
                .unwrap();
            let diamond = mod_api::ItemResource::of(
                &ItemStack::new("minecraft:diamond", 1)
                    .try_into_api()
                    .unwrap(),
            );
            let player_slot = ItemPlace::PlayerSlot {
                player: event.uuid,
                slot: 0,
            };
            let menu_slot = ItemPlace::MenuSlot { menu, slot: 72 };
            let own_slot = ItemPlace::MenuSlot { menu, slot: 9 };
            let cursor = menu.cursor();
            let mut seen = Vec::new();
            host.transaction(|host, tx| {
                seen.push(player_slot.extract(host, tx, &diamond, 1).unwrap());
                seen.push(menu_slot.extract(host, tx, &diamond, 1).unwrap());
                seen.push(own_slot.insert(host, tx, &diamond, 1).unwrap());
                seen.push(cursor.insert(host, tx, &diamond, 1).unwrap());
                seen.push(player_slot.amount(host));
                seen.push(menu_slot.amount(host));
                Ok::<_, ()>(())
            })
            .unwrap();
            SEEN.with(|s| *s.borrow_mut() = seen);
            mod_api::Flow::Cancel
        }
    }

    #[test]
    #[ignore = "daily"]
    fn menu_clicked_moves_the_owners_hotbar_slot_and_cursor() {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("owner", Box::new(Owner))].into();
        mod_platform::testing::with_mods(mods.clone(), || {
            sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    game.level.player_uuid = Some(playerdata::uuid_ints(12));
                    let owner = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .unwrap()
                        .player;
                    game.server.players.get_mut(owner).unwrap().common.inventory[0] =
                        Some(ItemStack::new("minecraft:diamond", 2));
                    let window = game
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .open_native_menu(
                            12,
                            5,
                            Tag::String("owner".into()),
                            vec![None; 45],
                            &mut game.server.players,
                        )
                        .unwrap();
                    click(game, lp, window);
                    // Each extract takes 1, the own slot and the cursor take 1; then 0 left
                    // in the first slot's pair of reads (2 - 1 - 1).
                    assert_eq!(SEEN.with(|s| s.borrow().clone()), [1, 1, 1, 1, 0, 0]);
                    let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                    let record = game.server.players.get(guest.player).unwrap();
                    assert!(record.common.inventory[0].is_none());
                    assert_eq!(record.common.carried.as_ref().map(|s| s.count), Some(1));
                    assert_eq!(guest.native_menu[9].as_ref().map(|s| s.count), Some(1));
                });
            });
        });
    }

    /// A hook running in another level than the owner's reaches the owner's own inventory,
    /// never the `Game`'s player: a full slot takes nothing, nothing drops, and the abort puts
    /// the giver's diamond back.
    #[test]
    #[ignore = "daily"]
    fn a_hook_in_another_level_leaves_the_owners_inventory_and_drops_alone() {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.level.player_uuid = Some(playerdata::uuid_ints(12));
                assert_ne!(lp.common.lv.dim().id(), "minecraft:the_nether");
                // The `Game`'s own player, living and with room: not the owner's, who is a guest.
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        sunrise_core::geometry::Vec3::new(8.5, 64.0, 8.5),
                    ));
                lp.common.pl.inventory.fill(None);
                let owner = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .player;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.dimension = "minecraft:the_nether".to_owned();
                    })
                    .unwrap();
                game.server
                    .players
                    .get_mut(owner)
                    .unwrap()
                    .common
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                let diamond = mod_api::ItemResource::of(
                    &ItemStack::new("minecraft:diamond", 1)
                        .try_into_api()
                        .unwrap(),
                );
                let slot = ItemPlace::PlayerSlot {
                    player: 12,
                    slot: 0,
                };
                // A diamond of another player moves to the owner, as a mod's transfer does: what
                // the owner can't take goes back, here by aborting the transaction.
                let giver_key = game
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
                    .get_mut(giver_key)
                    .unwrap()
                    .common
                    .inventory[0] = Some(ItemStack::new("minecraft:diamond", 1));
                let source = ItemPlace::PlayerSlot {
                    player: 13,
                    slot: 0,
                };
                let dropped = lp.common.lv.bodies.items.iter().len();
                let moved: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            let taken = source.extract(host, tx, &diamond, 1).unwrap();
                            assert_eq!(taken, 1);
                            assert_eq!(slot.insert(host, tx, &diamond, taken), Ok(0));
                            Err(())
                        });
                assert!(moved.is_err());
                assert!(lp.common.pl.inventory.iter().all(Option::is_none));
                let giver = game.server.players.get(giver_key).unwrap();
                assert_eq!(giver.common.inventory[0].as_ref().map(|s| s.count), Some(1));
                assert!(
                    game.server
                        .players
                        .get(owner)
                        .unwrap()
                        .common
                        .inventory
                        .iter()
                        .all(|s| {
                            s.as_ref()
                                .is_some_and(|s| s.count == 64 && &*s.item == "minecraft:stone")
                        })
                );
                assert_eq!(lp.common.lv.bodies.items.iter().len(), dropped);
            });
        });
    }

    /// An aborted write restores the Nether guest's inventory. A committed gift to that guest
    /// with a full inventory drops the overflow in their level, not the caller's.
    #[test]
    #[ignore = "daily"]
    fn a_non_owner_guest_in_another_level_keeps_their_stack_through_an_abort() {
        use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;

        if run_fresh_cases(
            "cut_layout::game::server_side::native_menu_inventory_tests::owner::a_non_owner_guest_in_another_level_keeps_their_stack_through_an_abort",
            "SUNRISE_CROSS_LEVEL_INVENTORY_CASE",
            &["overflow"],
        ) {
            return;
        }
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.level.player_uuid = Some(playerdata::uuid_ints(12));
                assert_ne!(lp.common.lv.dim().id(), "minecraft:the_nether");
                // A level is open while a player is in it.
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                    .unwrap();
                let stack = |game: &sunrise_gameplay::game::ServerGame<'_>,
                             lp: &sunrise_gameplay::game::server_side::ServerTurn,
                             snbt: &str| {
                    let host: &dyn mod_api::Host =
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
                    host.item_from_snbt(snbt).unwrap()
                };
                let stone = stack(game, lp, r#"{id:"minecraft:stone",count:64}"#);
                let diamond = stack(game, lp, r#"{id:"minecraft:diamond",count:1}"#);
                let nether_key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(13, |g| {
                        g.dimension = "minecraft:the_nether".to_owned();
                    })
                    .unwrap();
                game.server
                    .players
                    .get_mut(nether_key)
                    .unwrap()
                    .common
                    .inventory[0] = Some(ItemStack::new("minecraft:stone", 64));
                let player = {
                    let mut at = sunrise_gameplay::game::server_side::ServerAt {
                        g: &mut *game,
                        lp: &mut *lp,
                    };
                    let host: &mut dyn ServerHost = &mut at;
                    host.players().server_players()[1]
                };
                assert_eq!(player.uuid(), 13);
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, _| {
                            player.set_inventory_slot(host, 0, None).unwrap();
                            Err(())
                        });
                assert!(aborted.is_err());
                player
                    .with_inventory(
                        &sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp,
                        },
                        |view| {
                            let mut slots = view.iter();
                            let (slot, stack) = slots.next().unwrap();
                            assert_eq!(slot, 0);
                            assert_eq!(stack.project(), Some(stone));
                            assert!(slots.next().is_none());
                        },
                    )
                    .unwrap();

                game.server
                    .players
                    .get_mut(nether_key)
                    .unwrap()
                    .common
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                let dropped = lp.common.lv.bodies.items.iter().len();
                let given = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| Ok::<_, ()>(player.give_stack(host, diamond)));
                assert_eq!(given, Ok(Ok(None)));
                assert_eq!(lp.common.lv.bodies.items.iter().len(), dropped);
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                let overflows: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(_, item)| item)
                    .collect();
                let [overflow] = overflows.as_slice() else {
                    panic!("the full guest's level should have one overflow drop");
                };
                assert_eq!(overflow.stack, ItemStack::new("minecraft:diamond", 1));
                assert_eq!(overflow.pickup_delay, 0);
                assert_eq!(overflow.target, Some(playerdata::uuid_ints(player.uuid())));
            });
        });
    }
}

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
