#![cfg(test)]

use crate::game::native_live_holder_tests::{mod_holder, with_mod_parts};
use mod_api::{
    BlockEntityItemError as Error, Host, HostTransaction, ITEMS, ItemResource, ServerHost,
    TransactionContext, TransactionError,
};
use std::{ops::ControlFlow, sync::Arc};
use sunrise_core::nbt::Tag;
#[cfg(test)]
use sunrise_gameplay_common::game::SideGame as _;
use sunrise_gameplay_common::game::api_values::{StackReadError, TryIntoApi};
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::{BlockEntity, ModBlockEntity, ModContainer};

fn commit(host: &mut dyn ServerHost, test: impl FnOnce(&mut dyn ServerHost, &TransactionContext)) {
    host.transaction(|host, tx| {
        test(host, tx);
        Ok::<_, ()>(())
    })
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn internal_slots_preserve_automation_limits_and_nested_transactions() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::internal_slots_preserve_automation_limits_and_nested_transactions";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let get = |host: &dyn Host, slot| entity.item_slot(host, slot);
                let set = |host: &mut dyn ServerHost, tx: &TransactionContext, slot, stack| {
                    entity.set_item_slot(host, tx, slot, stack)
                };
                let pos = (1, 64, 1);
                let stone = lp.common.lv.world.block(1, 64, 1);
                let granite = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:granite")
                    .unwrap();
                let dirt = ItemStack::new("minecraft:dirt", 2).try_into_api().unwrap();
                let diamond = ItemStack::new("minecraft:diamond", 1)
                    .try_into_api()
                    .unwrap();
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Err(Error::Unavailable)
                );
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(
                            set(host, tx, 0, Some(dirt.clone())),
                            Err(Error::Unavailable)
                        );
                    },
                );
                let machine_slots = ModContainer {
                    slots: 2,
                    inputs: vec![0],
                    outputs: vec![1],
                    ..Default::default()
                };
                let replacement_slots = ModContainer {
                    slots: 1,
                    ..Default::default()
                };
                lp.common.lv.world.block_entities.set_mod_containers(
                    [
                        (stone.0, Arc::new(machine_slots)),
                        (granite.0, Arc::new(replacement_slots)),
                    ]
                    .into_iter()
                    .collect(),
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Ok(None)
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        2
                    ),
                    Err(Error::SlotOutOfBounds { slot: 2, slots: 2 })
                );
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(set(host, tx, 1, None), Ok(false));
                        assert_eq!(set(host, tx, 0, Some(dirt.clone())), Ok(true));
                        let level = entity.level();
                        let external = level.capability(host, &ITEMS, [1, 64, 1], None).unwrap();
                        assert_eq!(
                            external.insert_at(host, tx, 1, &ItemResource::of(&diamond), 1),
                            Ok(0)
                        );
                    },
                );
                let BlockEntity::Mod(holder) =
                    lp.common.lv.world.block_entities.get_mut(&pos).unwrap()
                else {
                    panic!()
                };
                *holder.item_slot_mut(2) = Some(ItemStack::new("minecraft:gold_ingot", 3));
                lp.common.lv.world.modified.clear();
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(
                                set(
                                    host,
                                    tx,
                                    0,
                                    Some(
                                        ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap()
                                    )
                                ),
                                Ok(true)
                            );
                            host.transaction(|host, child| {
                                assert_eq!(set(host, child, 1, Some(diamond.clone())), Ok(true));
                                Ok::<_, ()>(())
                            })
                            .unwrap();
                            assert_eq!(get(host, 1), Ok(Some(diamond.clone())));
                            Err(())
                        });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Ok(Some(dirt.clone()))
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1
                    ),
                    Ok(None)
                );
                assert!(
                    lp.common.lv.world.modified.is_empty(),
                    "aborted writes need no save"
                );
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(
                            set(
                                host,
                                tx,
                                0,
                                Some(ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap())
                            ),
                            Ok(true)
                        );
                        assert_eq!(set(host, tx, 1, Some(diamond.clone())), Ok(true));
                    },
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Ok(Some(
                        ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap()
                    ))
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1
                    ),
                    Ok(Some(diamond.clone()))
                );
                assert!(
                    lp.common.lv.world.modified.contains(&(0, 0)),
                    "committed internal slot writes require a save"
                );
                let BlockEntity::Mod(holder) = lp.common.lv.world.block_entities.get(&pos).unwrap()
                else {
                    panic!()
                };
                assert_eq!(
                    holder.items[2],
                    Some(ItemStack::new("minecraft:gold_ingot", 3)),
                    "saved excess is not truncated"
                );
                let before_revision = holder.revision();
                assert_eq!(
                    ItemStack::new("missing:item", 1).try_into_api(),
                    Err(StackReadError::UnknownItem)
                );
                assert_eq!(
                    ItemStack::new("minecraft:dirt", 0).try_into_api(),
                    Err(StackReadError::Empty)
                );
                lp.common.lv.world.modified.clear();
                let mut component = ItemStack::new("minecraft:diamond", 5);
                component
                    .data_mut()
                    .set_other("minecraft:max_stack_size", Some(Tag::Int(4)));
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(set(host, tx, 1, Some(diamond.clone())), Ok(false));
                        assert_eq!(
                            set(host, tx, 2, None),
                            Err(Error::SlotOutOfBounds { slot: 2, slots: 2 })
                        );
                        for (stack, error) in [
                            (
                                ItemStack::new("minecraft:diamond", 65),
                                Error::StackRejected(mod_api::StackWriteError::CountExceeded {
                                    maximum: 64,
                                }),
                            ),
                            (
                                ItemStack::new("minecraft:diamond_sword", 2),
                                Error::StackRejected(mod_api::StackWriteError::CountExceeded {
                                    maximum: 1,
                                }),
                            ),
                            (
                                component.clone(),
                                Error::StackRejected(mod_api::StackWriteError::CountExceeded {
                                    maximum: 4,
                                }),
                            ),
                            (ItemStack::new("minecraft:air", 1), Error::InvalidStack),
                        ] {
                            let stack = stack.try_into_api().unwrap();
                            assert_eq!(set(host, tx, 1, Some(stack)), Err(error));
                        }
                    },
                );
                let BlockEntity::Mod(holder) = lp.common.lv.world.block_entities.get(&pos).unwrap()
                else {
                    panic!()
                };
                assert_eq!(holder.revision(), before_revision);
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1
                    ),
                    Ok(Some(diamond))
                );
                assert!(lp.common.lv.world.modified.is_empty());
                component.count = 4;
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(
                            set(host, tx, 1, Some(component.try_into_api().unwrap())),
                            Ok(true)
                        );
                        assert_eq!(get(host, 1), Ok(Some(component.try_into_api().unwrap())));
                        assert_eq!(set(host, tx, 1, None), Ok(true));
                    },
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1
                    ),
                    Ok(None)
                );
                let level = entity.level();
                lp.common.lv.world.block_entities.remove(&pos);
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Err(Error::Stale)
                );
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(set(host, tx, 0, None), Err(Error::Stale));
                    },
                );
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::Chest(vec![None; 27]));
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(get(host, 0), Err(Error::Stale));
                        assert_eq!(set(host, tx, 0, None), Err(Error::Stale));
                    },
                );
                lp.common.lv.world.set(1, 64, 1, granite).unwrap();
                let replacement =
                    ModBlockEntity::new("live_bench:ticker".into(), Default::default());
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::Mod(Box::new(replacement)));
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Err(Error::Stale)
                );
                let replacement = game.block_entity(lp, level, [1, 64, 1]).unwrap();
                assert_ne!(entity, replacement);
                let get = |host: &dyn Host, slot| replacement.item_slot(host, slot);
                let set = |host: &mut dyn ServerHost, tx: &TransactionContext, slot, stack| {
                    replacement.set_item_slot(host, tx, slot, stack)
                };
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(
                            set(host, tx, 1, None),
                            Err(Error::SlotOutOfBounds { slot: 1, slots: 1 })
                        );
                        assert_eq!(set(host, tx, 0, Some(dirt.clone())), Ok(true));
                    },
                );
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Ok(Some(dirt))
                );
                game.native_lifecycle
                    .begin_open(Some(mod_api::Authority::IntegratedServer));
                assert_eq!(
                    get(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        0
                    ),
                    Err(Error::Stale)
                );
                assert!(game.transactions.is_empty());
            });
        });
    });
}

/// A mod holder with nine container slots and `keys` entries of saved data beside them.
fn container_holder(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    keys: usize,
) -> mod_api::BlockEntityRef {
    let entity = mod_holder(game, lp);
    let stone = lp.common.lv.world.block(1, 64, 1);
    lp.common.lv.world.block_entities.set_mod_containers(
        [(
            stone.0,
            Arc::new(ModContainer {
                slots: 9,
                inputs: (0..9).collect(),
                outputs: (0..9).collect(),
                ..Default::default()
            }),
        )]
        .into_iter()
        .collect(),
    );
    let BlockEntity::Mod(holder) = lp
        .common
        .lv
        .world
        .block_entities
        .get_mut(&(1, 64, 1))
        .unwrap()
    else {
        panic!()
    };
    holder.items = vec![None; 9];
    for key in 0..keys {
        holder
            .nbt
            .insert(format!("k{key}").as_str().into(), Tag::Long(key as i64));
    }
    entity
}

#[test]
#[ignore = "daily"]
fn container_moves_roll_back_slots_and_saved_data_in_any_order() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::container_moves_roll_back_slots_and_saved_data_in_any_order";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = container_holder(game, lp, 3);
                let level = entity.level();
                let items = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        [1, 64, 1],
                        None,
                    )
                    .unwrap();
                let dirt =
                    ItemResource::of(&ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap());
                let saved =
                    |_game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        let BlockEntity::Mod(holder) =
                            lp.common.lv.world.block_entities.get(&(1, 64, 1)).unwrap()
                        else {
                            panic!()
                        };
                        (
                            holder.items.clone(),
                            holder.nbt.clone(),
                            holder.data.clone(),
                        )
                    };
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| assert_eq!(items.insert_at(host, tx, 0, &dirt, 10), Ok(10)),
                );
                let before = saved(game, lp);
                // Slot writes, then a whole-entity write, then slots again, through nested
                // transactions that commit into one that aborts.
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(items.extract_at(host, tx, 0, &dirt, 4), Ok(4));
                            assert_eq!(items.insert_at(host, tx, 3, &dirt, 7), Ok(7));
                            host.transaction(|host, child| {
                                assert_eq!(items.insert_at(host, child, 0, &dirt, 50), Ok(50));
                                assert_eq!(entity.set_data_slots(host, vec![7]), Ok(true));
                                assert_eq!(items.extract_at(host, child, 3, &dirt, 2), Ok(2));
                                Ok::<_, ()>(())
                            })
                            .unwrap();
                            host.transaction(|host, child| {
                                assert_eq!(items.insert_at(host, child, 8, &dirt, 1), Ok(1));
                                Err::<(), ()>(())
                            })
                            .unwrap_err();
                            assert_eq!(
                                items.amount(host, 8),
                                0,
                                "the child's abort undid its slot"
                            );
                            assert_eq!(items.amount(host, 0), 56);
                            Err(())
                        });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(
                    saved(game, lp),
                    before,
                    "slots, saved data and data slots back as they were"
                );
                // The same writes committed stay.
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(items.extract_at(host, tx, 0, &dirt, 4), Ok(4));
                        assert_eq!(entity.set_data_slots(host, vec![9]), Ok(true));
                        assert_eq!(items.insert_at(host, tx, 5, &dirt, 3), Ok(3));
                    },
                );
                let (slots, nbt, data) = saved(game, lp);
                assert_eq!(slots[0].as_ref().map(|s| s.count), Some(6));
                assert_eq!(slots[5].as_ref().map(|s| s.count), Some(3));
                assert_eq!(data, [9]);
                assert_eq!(nbt.len(), 3, "the saved data beside the slots is untouched");
                assert!(game.transactions.is_empty());
            });
        });
    });
}

fn dirt() -> ItemResource {
    ItemResource::of(&ItemStack::new("minecraft:dirt", 1).try_into_api().unwrap())
}

/// A mod holder's slots, saved data and data slots, compared whole.
fn holder_state(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> (
    Vec<Option<ItemStack>>,
    sunrise_core::nbt::Compound,
    Vec<i32>,
) {
    let BlockEntity::Mod(holder) = lp.common.lv.world.block_entities.get(&(1, 64, 1)).unwrap()
    else {
        panic!()
    };
    (
        holder.items.clone(),
        holder.nbt.clone(),
        holder.data.clone(),
    )
}

#[test]
#[ignore = "daily"]
fn a_container_move_keeps_one_slot_not_the_entity() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::a_container_move_keeps_one_slot_not_the_entity";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = container_holder(game, lp, 100_000);
                let level = entity.level();
                let items = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        [1, 64, 1],
                        None,
                    )
                    .unwrap();
                let before = holder_state(game, lp);
                // Moves as `move_once` makes them: each in its own transaction, nested in a root.
                game.storage_scope(lp, |game, lp, _| {
                    for _ in 0..50 {
                        for put in [true, false] {
                            (&mut game.at(lp) as &mut dyn ServerHost)
                                .transaction(|host, tx| {
                                    let moved = if put {
                                        items.insert_at(host, tx, 0, &dirt(), 1)
                                    } else {
                                        items.extract_at(host, tx, 0, &dirt(), 1)
                                    };
                                    assert_eq!(moved, Ok(1));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                        }
                    }
                    assert_eq!(
                        game.journal_kept(),
                        (0, 1),
                        "one slot kept, the entity not copied"
                    );
                    ((), false)
                });
                assert_eq!(holder_state(game, lp), before);
                // A hopper's slot has its cooldown beside it: kept whole.
                let hopper = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:hopper")
                    .unwrap();
                lp.common.lv.world.set(3, 64, 1, hopper).unwrap();
                lp.common.lv.world.block_entities.insert(
                    (3, 64, 1),
                    BlockEntity::for_block("minecraft:hopper").unwrap(),
                );
                let hopper = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        [3, 64, 1],
                        None,
                    )
                    .unwrap();
                game.storage_scope(lp, |game, lp, _| {
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| hopper.insert_at(host, tx, 0, &dirt(), 1))
                        .unwrap();
                    assert_eq!(game.journal_kept(), (1, 0));
                    ((), false)
                });
                assert!(game.transactions.is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_child_whole_capture_keeps_its_older_slot_entries() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::a_child_whole_capture_keeps_its_older_slot_entries";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = container_holder(game, lp, 3);
                let level = entity.level();
                let items = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        [1, 64, 1],
                        None,
                    )
                    .unwrap();
                let insert = |host: &mut dyn ServerHost, slot: usize, n: u32| {
                    host.transaction(|host, tx| {
                        assert_eq!(items.insert_at(host, tx, slot, &dirt(), n), Ok(n));
                        Ok::<_, ()>(())
                    })
                    .unwrap()
                };
                let whole = |host: &mut dyn ServerHost, value: i32| {
                    host.transaction(|host, _| {
                        assert_eq!(entity.set_data_slots(host, vec![value]), Ok(true));
                        Ok::<_, ()>(())
                    })
                    .unwrap()
                };
                let before = holder_state(game, lp);
                // Each case runs in a root that aborts, and the root itself touches nothing.
                let cases: [(&str, &dyn Fn(&mut dyn ServerHost)); 4] = [
                    ("a child fills an empty slot, then is kept whole", &|host| {
                        host.transaction(|host, _| {
                            insert(host, 0, 10);
                            whole(host, 7);
                            Ok::<_, ()>(())
                        })
                        .unwrap()
                    }),
                    ("a grandchild's slot, then the child kept whole", &|host| {
                        host.transaction(|host, _| {
                            host.transaction(|host, _| {
                                insert(host, 2, 4);
                                Ok::<_, ()>(())
                            })
                            .unwrap();
                            whole(host, 8);
                            Ok::<_, ()>(())
                        })
                        .unwrap()
                    }),
                    ("kept whole first, then a slot", &|host| {
                        host.transaction(|host, _| {
                            whole(host, 9);
                            insert(host, 1, 5);
                            Ok::<_, ()>(())
                        })
                        .unwrap()
                    }),
                    (
                        "three depths writing one slot around a whole capture",
                        &|host| {
                            host.transaction(|host, _| {
                                host.transaction(|host, _| {
                                    host.transaction(|host, _| {
                                        insert(host, 4, 3);
                                        Ok::<_, ()>(())
                                    })
                                    .unwrap();
                                    whole(host, 10);
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                insert(host, 4, 6);
                                Ok::<_, ()>(())
                            })
                            .unwrap()
                        },
                    ),
                ];
                for (case, write) in cases {
                    let aborted: Result<(), TransactionError<()>> =
                        (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            as &mut dyn ServerHost)
                            .transaction(|host, _| {
                                write(host);
                                Err(())
                            });
                    assert!(aborted.is_err());
                    assert_eq!(holder_state(game, lp), before, "{case}");
                }
                assert!(game.transactions.is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_insert_past_a_short_mod_list_rolls_back_its_length() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::an_insert_past_a_short_mod_list_rolls_back_its_length";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = container_holder(game, lp, 3);
                let BlockEntity::Mod(holder) = lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .get_mut(&(1, 64, 1))
                    .unwrap()
                else {
                    panic!()
                };
                holder.items.clear();
                let level = entity.level();
                let items = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        [1, 64, 1],
                        None,
                    )
                    .unwrap();
                let before = holder_state(game, lp);
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(items.insert_at(host, tx, 5, &dirt(), 7), Ok(7));
                            Err(())
                        });
                assert!(aborted.is_err());
                assert_eq!(
                    holder_state(game, lp),
                    before,
                    "the list is empty again, not six long"
                );
            });
        });
    });
}

/// Each block whose slots the journal keeps one at a time, with its block entity and these
/// stacks, at `pos`.
fn container_at(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    block: &str,
) -> Vec<Option<ItemStack>> {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
    let mut entity = BlockEntity::for_block(block).unwrap();
    let mut worn = ItemStack::new("minecraft:iron_pickaxe", 1);
    worn.damage = 17;
    let stacks = [
        Some(ItemStack::new("minecraft:stone", 64)),
        None,
        Some(ItemStack::new("minecraft:dirt", 3)),
        Some(worn),
    ];
    for (slot, stack) in entity.slots_mut().iter_mut().zip(stacks) {
        *slot = stack;
    }
    let slots = entity.slots().to_vec();
    lp.common.lv.world.block_entities.insert(pos, entity);
    slots
}

fn slots_at(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> Option<Vec<Option<ItemStack>>> {
    Some(
        lp.common
            .lv
            .world
            .block_entities
            .get(&pos)?
            .slots()
            .to_vec(),
    )
}

#[test]
#[ignore = "daily"]
fn each_slot_journalled_container_aborts_to_its_exact_stacks() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::each_slot_journalled_container_aborts_to_its_exact_stacks";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let level = entity.level();
                for block in [
                    "minecraft:chest",
                    "minecraft:barrel",
                    "minecraft:shulker_box",
                ] {
                    let pos = (3, 64, 1);
                    let before = container_at(game, lp, pos, block);
                    let items = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &ITEMS,
                            [3, 64, 1],
                            None,
                        )
                        .unwrap();
                    let stone =
                        ItemResource::of(&before[0].clone().unwrap().try_into_api().unwrap());
                    let aborted: Result<(), TransactionError<()>> =
                        (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            as &mut dyn ServerHost)
                            .transaction(|host, _| {
                                host.transaction(|host, tx| {
                                    assert_eq!(items.extract_at(host, tx, 0, &stone, 10), Ok(10));
                                    assert_eq!(items.insert_at(host, tx, 1, &dirt(), 5), Ok(5));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                host.transaction(|host, tx| {
                                    assert_eq!(items.extract_at(host, tx, 2, &dirt(), 3), Ok(3));
                                    assert_eq!(items.insert_at(host, tx, 0, &stone, 4), Ok(4));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                Err(())
                            });
                    assert!(aborted.is_err());
                    assert_eq!(slots_at(game, lp, pos), Some(before), "{block}");
                    lp.common.lv.world.block_entities.remove(&pos);
                }
                // A mod's own full-length slot list, written with `set_item_slot`.
                let entity = container_holder(game, lp, 3);
                let before = holder_state(game, lp);
                let stack = ItemStack::new("minecraft:dirt", 2).try_into_api().unwrap();
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(entity.set_item_slot(host, tx, 3, Some(stack)), Ok(true));
                            Err(())
                        });
                assert!(aborted.is_err());
                assert_eq!(holder_state(game, lp), before);
                assert!(game.transactions.is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_kept_slot_goes_back_only_into_the_block_entity_it_came_from() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::a_kept_slot_goes_back_only_into_the_block_entity_it_came_from";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let level = entity.level();
                let at @ [x, y, z] = [3, 64, 1];
                let pos = (x, y, z);
                let [chest, barrel, air] = ["minecraft:chest", "minecraft:barrel", "minecraft:air"]
                    .map(|name| {
                        mod_api::prelude::BlockStatesHost::block_state_id(
                            &sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            name,
                        )
                        .unwrap()
                    });
                let stone =
                    ItemResource::of(&ItemStack::new("minecraft:stone", 1).try_into_api().unwrap());
                let replace = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                               lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                               state,
                               commit: bool| {
                    let items = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &ITEMS,
                            at,
                            None,
                        )
                        .unwrap();
                    let result: Result<(), TransactionError<()>> =
                        (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            as &mut dyn ServerHost)
                            .transaction(|host, tx| {
                                assert_eq!(items.extract_at(host, tx, 0, &stone, 10), Ok(10));
                                assert!(
                                    level
                                        .set_block(host, at, state, mod_api::BlockUpdateFlags::NONE)
                                        .unwrap()
                                );
                                assert_eq!(level.block_state(host, at), Some(state));
                                if commit { Ok(()) } else { Err(()) }
                            });
                    assert_eq!(result.is_ok(), commit);
                };

                let before = container_at(game, lp, pos, "minecraft:chest");
                for state in [air, barrel] {
                    replace(game, lp, state, false);
                    assert_eq!(
                        level.block_state(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            at
                        ),
                        Some(chest)
                    );
                    assert_eq!(slots_at(game, lp, pos).as_ref(), Some(&before));
                }

                replace(game, lp, barrel, true);
                assert_eq!(
                    level.block_state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        at
                    ),
                    Some(barrel)
                );
                let slots = slots_at(game, lp, pos).expect("the barrel's block entity");
                assert!(
                    slots.iter().all(Option::is_none),
                    "the chest's kept slot must not be written into the barrel: {slots:?}"
                );

                container_at(game, lp, pos, "minecraft:chest");
                replace(game, lp, air, true);
                assert_eq!(
                    level.block_state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        at
                    ),
                    Some(air)
                );
                assert_eq!(slots_at(game, lp, pos), None);

                // An engine-side swap outside the journal survives abort. Even an entity of the
                // same kind at the same position must not receive the old chest's 64 stone.
                container_at(game, lp, pos, "minecraft:chest");
                let items = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &ITEMS,
                        at,
                        None,
                    )
                    .unwrap();
                let _ = game.storage_transaction(lp, |game, lp, tx| {
                    assert_eq!(
                        items.extract_at(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            tx,
                            0,
                            &stone,
                            10
                        ),
                        Ok(10)
                    );
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .replace(pos, BlockEntity::for_block("minecraft:chest").unwrap());
                    Err::<(), ()>(())
                });
                let slots = slots_at(game, lp, pos).expect("the replacement chest's block entity");
                assert!(
                    slots.iter().all(Option::is_none),
                    "the kept slot must not be restored into the replacement chest: {slots:?}"
                );
                assert!(game.transactions.is_empty());
            });
        });
    });
}

/// The cost a slot journal saves, measured: opt-in (`SUNRISE_JOURNAL_TIMING=1`), as wall-clock
/// time depends on the machine. `a_container_move_keeps_one_slot_not_the_entity` is the
/// regression test; this prints the numbers for a pull request.
#[test]
#[ignore = "needs prepared resources in SUNRISE_TEST_RESOURCES; runs in an isolated scratch process"]
fn timing_container_moves_beside_saved_data() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::timing_container_moves_beside_saved_data";
    if std::env::var_os("SUNRISE_JOURNAL_TIMING").is_none() {
        return;
    }
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp2| {
                let time = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                            lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                            keys: usize| {
                    let entity = container_holder(game, lp, keys);
                    let level = entity.level();
                    let items = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &ITEMS,
                            [1, 64, 1],
                            None,
                        )
                        .unwrap();
                    let start = std::time::Instant::now();
                    commit(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |host, _| {
                            for _ in 0..500 {
                                host.transaction(|host, tx| {
                                    assert_eq!(items.insert_at(host, tx, 0, &dirt(), 1), Ok(1));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                host.transaction(|host, tx| {
                                    assert_eq!(items.extract_at(host, tx, 0, &dirt(), 1), Ok(1));
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                            }
                        },
                    );
                    start.elapsed()
                };
                time(game, lp2, 1);
                let small = time(game, lp2, 1);
                let large = time(game, lp2, 100_000);
                eprintln!(
                    "1,000 container moves: {small:?} beside 1 key, {large:?} beside 100,000"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn storage_asks_a_game_container_by_kind_and_rolls_back_with_its_transaction() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::storage_asks_a_game_container_by_kind_and_rolls_back_with_its_transaction";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let level = entity.level();
                let chest = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                lp.common.lv.world.set(3, 64, 1, chest).unwrap();
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((3, 64, 1), BlockEntity::Chest(vec![None; 27]));
                let of =
                    |id: &str| ItemResource::of(&ItemStack::new(id, 1).try_into_api().unwrap());
                let (stone, dirt) = (of("minecraft:stone"), of("minecraft:dirt"));
                let storage = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mod_api::STORAGE,
                        [3, 64, 1],
                        None,
                    )
                    .unwrap();
                assert_eq!(
                    storage.space_for(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &stone
                    ),
                    Ok(27 * 64)
                );
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(storage.insert(host, tx, &stone, 100), Ok(100));
                        assert_eq!(storage.insert(host, tx, &dirt, 5), Ok(5));
                    },
                );
                assert_eq!(
                    storage.amount(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &stone
                    ),
                    Ok(100)
                );
                assert_eq!(
                    storage.space_for(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &stone
                    ),
                    Ok(24 * 64 + 28),
                    "two stone slots, one dirt"
                );
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            assert_eq!(storage.extract(host, tx, &stone, 70), Ok(70));
                            assert_eq!(storage.insert(host, tx, &dirt, 2000), Ok(25 * 64 + 59));
                            Err(())
                        });
                assert!(aborted.is_err());
                assert_eq!(
                    storage.amount(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &stone
                    ),
                    Ok(100)
                );
                assert_eq!(
                    storage.amount(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &dirt
                    ),
                    Ok(5)
                );
                let BlockEntity::Chest(slots) =
                    lp.common.lv.world.block_entities.get(&(3, 64, 1)).unwrap()
                else {
                    panic!()
                };
                let counts: Vec<u32> = slots.iter().flatten().map(|s| s.count).collect();
                assert_eq!(
                    counts,
                    [64, 36, 5],
                    "slots back as they were, in their order"
                );
                let mut visited = Vec::new();
                storage
                    .visit_entries(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mut |kind, amount| {
                            visited.push((kind.clone(), amount));
                            ControlFlow::Continue(())
                        },
                    )
                    .unwrap();
                assert_eq!(
                    visited,
                    [(stone.clone(), 64), (stone.clone(), 36), (dirt, 5)]
                );
                // A furnace exposes only its input from above, and its output then fuel from below.
                let furnace = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:furnace")
                    .unwrap();
                lp.common.lv.world.set(5, 64, 1, furnace).unwrap();
                let (fuel, output) = ("minecraft:coal", "minecraft:iron_ingot");
                let mut furnace_entity = BlockEntity::for_block("minecraft:furnace").unwrap();
                furnace_entity.slots_mut()[1] = Some(ItemStack::new(fuel, 7));
                furnace_entity.slots_mut()[2] = Some(ItemStack::new(output, 11));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((5, 64, 1), furnace_entity);
                let top = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mod_api::STORAGE,
                        [5, 64, 1],
                        Some(mod_api::Direction::Up),
                    )
                    .unwrap();
                let bottom = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mod_api::STORAGE,
                        [5, 64, 1],
                        Some(mod_api::Direction::Down),
                    )
                    .unwrap();
                commit(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    |host, tx| {
                        assert_eq!(
                            top.insert(host, tx, &stone, 200),
                            Ok(64),
                            "the input slot only"
                        );
                        assert_eq!(bottom.extract(host, tx, &stone, 64), Ok(0), "not the input");
                    },
                );
                assert_eq!(
                    top.amount(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &stone
                    ),
                    Ok(64),
                    "input is still occupied"
                );
                let mut bottom_entries = Vec::new();
                bottom
                    .visit_entries(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mut |kind, amount| {
                            bottom_entries.push((kind.clone(), amount));
                            ControlFlow::Continue(())
                        },
                    )
                    .unwrap();
                assert_eq!(bottom_entries, [(of(output), 11), (of(fuel), 7)]);
                assert!(game.transactions.is_empty());
            });
        });
    });
}

/// A block entity's whole state, and a hopper's cooldown beside it, compared as text: what an
/// abort must put back whatever kind of container it is.
fn whole_state(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> String {
    format!(
        "{:?} {:?}",
        lp.common.lv.world.block_entities.get(&pos),
        lp.lv.hoppers.get(&pos).map(|h| h.cooldown)
    )
}

#[test]
#[ignore = "daily"]
fn storage_writes_abort_to_the_exact_state_of_every_container_kind() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::storage_writes_abort_to_the_exact_state_of_every_container_kind";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let level = entity.level();
                let pos = (3, 64, 1);
                let of =
                    |id: &str| ItemResource::of(&ItemStack::new(id, 1).try_into_api().unwrap());
                // Each kind with an item it takes through the side asked, and why it is here.
                let kinds = [
                    ("minecraft:chest", None, "minecraft:dirt"),
                    ("minecraft:barrel", None, "minecraft:dirt"),
                    ("minecraft:shulker_box", None, "minecraft:dirt"),
                    ("minecraft:dispenser", None, "minecraft:dirt"),
                    // An insert into an empty hopper sets its cooldown.
                    ("minecraft:hopper", None, "minecraft:dirt"),
                    // An input into an empty furnace restarts its cooking.
                    (
                        "minecraft:furnace",
                        Some(mod_api::Direction::Up),
                        "minecraft:raw_iron",
                    ),
                    // A disc starts its song at the root commit.
                    ("minecraft:jukebox", None, "minecraft:music_disc_cat"),
                    // A pot keeps its item in its saved data.
                    ("minecraft:decorated_pot", None, "minecraft:dirt"),
                    // Blaze powder goes to its fuel slot, the one slot it takes.
                    ("minecraft:brewing_stand", None, "minecraft:blaze_powder"),
                ];
                for (block, side, item) in kinds {
                    // Placed as the game places it, so each gets its own block entity.
                    for name in ["minecraft:air", block] {
                        let state = game.pack.assets.registry.default_state(name).unwrap();
                        game.level_set_block(
                            lp,
                            level,
                            [3, 64, 1],
                            state,
                            mod_api::BlockUpdateFlags::NONE,
                        )
                        .unwrap();
                    }
                    lp.lv.hoppers.remove(&pos);
                    let storage = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &mod_api::STORAGE,
                            [3, 64, 1],
                            side,
                        )
                        .unwrap_or_else(|| panic!("{block} must answer STORAGE"));
                    let resource = of(item);
                    let before = whole_state(game, lp, pos);
                    let aborted: Result<(), TransactionError<()>> =
                        (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                            as &mut dyn ServerHost)
                            .transaction(|host, _| {
                                host.transaction(|host, tx| {
                                    assert_eq!(
                                        storage.insert(host, tx, &resource, 1),
                                        Ok(1),
                                        "{block}"
                                    );
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                host.transaction(|host, tx| {
                                    assert_eq!(
                                        storage.extract(host, tx, &resource, 1),
                                        Ok(1),
                                        "{block}"
                                    );
                                    assert_eq!(
                                        storage.insert(host, tx, &resource, 1),
                                        Ok(1),
                                        "{block}"
                                    );
                                    Ok::<_, ()>(())
                                })
                                .unwrap();
                                Err(())
                            });
                    assert!(aborted.is_err());
                    assert_eq!(
                        whole_state(game, lp, pos),
                        before,
                        "{block} after the abort"
                    );
                    // Committed, the item is there.
                    commit(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        |host, tx| {
                            assert_eq!(storage.insert(host, tx, &resource, 1), Ok(1), "{block}")
                        },
                    );
                    assert_eq!(
                        storage.amount(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &resource
                        ),
                        Ok(1),
                        "{block}"
                    );
                }
                assert!(game.transactions.is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_aborted_bulk_transfer_conserves_every_item() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::an_aborted_bulk_transfer_conserves_every_item";
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let entity = mod_holder(game, lp);
                let level = entity.level();
                let (a, b) = ((3, 64, 1), (5, 64, 1));
                container_at(game, lp, a, "minecraft:chest");
                container_at(game, lp, b, "minecraft:barrel");
                let from = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mod_api::STORAGE,
                        [3, 64, 1],
                        None,
                    )
                    .unwrap();
                let to = level
                    .capability(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &mod_api::STORAGE,
                        [5, 64, 1],
                        None,
                    )
                    .unwrap();
                let kinds: Vec<ItemResource> = ["minecraft:stone", "minecraft:dirt"]
                    .iter()
                    .map(|id| ItemResource::of(&ItemStack::new(id, 1).try_into_api().unwrap()))
                    .collect();
                let total =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        let mut n = 0;
                        for kind in &kinds {
                            n += from
                                .amount(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp,
                                    },
                                    kind,
                                )
                                .unwrap()
                                + to.amount(
                                    &mut sunrise_gameplay::game::server_side::ServerAt {
                                        g: game,
                                        lp,
                                    },
                                    kind,
                                )
                                .unwrap();
                        }
                        n
                    };
                let (before_a, before_b) = (slots_at(game, lp, a), slots_at(game, lp, b));
                let before = total(game, lp);
                let aborted: Result<(), TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn ServerHost)
                        .transaction(|host, tx| {
                            let moved = mod_api::transfer_matching(
                                host,
                                &from,
                                &to,
                                |_| true,
                                u64::MAX,
                                tx,
                            )
                            .expect("test transfer succeeds");
                            assert!(moved > 0);
                            Err(())
                        });
                assert!(aborted.is_err());
                assert_eq!(
                    (slots_at(game, lp, a), slots_at(game, lp, b)),
                    (before_a, before_b)
                );
                let moved = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, tx| {
                        mod_api::transfer_matching(host, &from, &to, |_| true, u64::MAX, tx)
                    })
                    .unwrap();
                assert_eq!(moved, 68, "64 stone, 3 dirt and the worn pickaxe");
                assert_eq!(total(game, lp), before);
                assert!(game.transactions.is_empty());
            });
        });
    });
}

/// The comparison behind `STORAGE`'s guidance, in the engine: `cells` barrel pairs, each a
/// source full of stacks and an empty sink, moved 8 items a pipe a tick, one move in ten
/// aborted after it wrote. Today's pipe asks `ITEMS` on both sides and calls `move_resources`
/// every tick, busy or not; the `STORAGE` pipe keeps its two handlers and stops asking once a
/// source has nothing left. Opt-in (`SUNRISE_STORAGE_TIMING=1`, `SUNRISE_STORAGE_CELLS` for the
/// grid size, 1,024 by default), as wall-clock time depends on the machine; it prints the pipe
/// code's time per tick, busy and idle, and fails if an item is made or lost.
#[test]
#[ignore = "needs prepared resources in SUNRISE_TEST_RESOURCES; runs in an isolated scratch process"]
fn timing_storage_against_items_across_barrel_cells() {
    const NAME: &str = "cut_layout::game::server_side::native_block_entity_item_tests::timing_storage_against_items_across_barrel_cells";
    if std::env::var_os("SUNRISE_STORAGE_TIMING").is_none() {
        return;
    }
    let cells: i32 = std::env::var("SUNRISE_STORAGE_CELLS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1024);
    with_mod_parts(NAME, |root| {
        super::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
            let entity = mod_holder(game, lp);
            let level = entity.level();
            let side = (cells as f64).sqrt().ceil() as i32;
            for cx in 0..=(side * 2) / 16 {
                for cz in 0..=side / 16 {
                    lp.common.lv.world.chunks.insert(
                        (cx, cz),
                        Arc::new(sunrise_level::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            let at = |cell: i32| (cell % side * 2, cell / side);
            let kinds = ["minecraft:stone", "minecraft:dirt", "minecraft:cobblestone"];
            let fill = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                for cell in 0..cells {
                    let (x, z) = at(cell);
                    for (y, full) in [(64, true), (66, false)] {
                        let state = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:barrel")
                            .unwrap();
                        lp.common.lv.world.set(x, y, z, state).unwrap();
                        let mut barrel = BlockEntity::for_block("minecraft:barrel").unwrap();
                        if full {
                            for (slot, stack) in barrel.slots_mut().iter_mut().enumerate() {
                                *stack = Some(ItemStack::new(kinds[slot % 3], 64));
                            }
                        }
                        lp.common.lv.world.block_entities.insert((x, y, z), barrel);
                    }
                }
            };
            let resources: Vec<ItemResource> = kinds
                .iter()
                .map(|id| ItemResource::of(&ItemStack::new(id, 1).try_into_api().unwrap()))
                .collect();
            let total = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                let mut n = 0u64;
                for cell in 0..cells {
                    let (x, z) = at(cell);
                    for y in [64, 66] {
                        let storage = level
                            .capability(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &mod_api::STORAGE, [x, y, z], None)
                            .unwrap();
                        for kind in &resources {
                            n += storage.amount(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, kind).unwrap();
                        }
                    }
                }
                n
            };
            let report = |label: &str,
                          busy: (u32, std::time::Duration),
                          idle: std::time::Duration| {
                eprintln!(
                    "{label}: {cells} cells, {:.3} ms a tick while moving ({} ticks), {:.3} ms a tick idle",
                    busy.1.as_secs_f64() * 1e3 / f64::from(busy.0.max(1)),
                    busy.0,
                    idle.as_secs_f64() * 1e3 / 200.0
                );
            };
            // Today's pipe.
            fill(game, lp);
            let before = total(game, lp);
            let mut moves = 0u32;
            let mut run_items = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                let mut moved = 0;
                for cell in 0..cells {
                    let (x, z) = at(cell);
                    let below =
                        level.capability(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &ITEMS, [x, 64, z], Some(mod_api::Direction::Up));
                    let above =
                        level.capability(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &ITEMS, [x, 66, z], Some(mod_api::Direction::Down));
                    let (Some(below), Some(above)) = (below, above) else {
                        continue;
                    };
                    moves += 1;
                    let abort = moves.is_multiple_of(10);
                    let result = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp } as &mut dyn ServerHost).transaction(|host, tx| {
                        let n = mod_api::resource_util::move_resources(
                            host,
                            &below,
                            &above,
                            |_, _| true,
                            8,
                            Some(tx),
                        )
                        .map_err(|_| 0u32)?;
                        if abort && n > 0 { Err(n) } else { Ok(n) }
                    });
                    moved += result.unwrap_or(0);
                }
                moved
            };
            let (mut ticks, start) = (0, std::time::Instant::now());
            while run_items(game, lp) > 0 && ticks < 2000 {
                ticks += 1;
            }
            let busy = (ticks, start.elapsed());
            let start = std::time::Instant::now();
            for _ in 0..200 {
                run_items(game, lp);
            }
            report("ITEMS, every tick", busy, start.elapsed());
            assert_eq!(total(game, lp), before, "ITEMS: every item is still there");
            // The STORAGE pipe.
            fill(game, lp);
            let before = total(game, lp);
            let pipes: Vec<_> = (0..cells)
                .map(|cell| {
                    let (x, z) = at(cell);
                    let from = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &mod_api::STORAGE,
                            [x, 64, z],
                            Some(mod_api::Direction::Up),
                        )
                        .unwrap();
                    let to = level
                        .capability(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &mod_api::STORAGE,
                            [x, 66, z],
                            Some(mod_api::Direction::Down),
                        )
                        .unwrap();
                    (from, to)
                })
                .collect();
            let mut awake = vec![true; pipes.len()];
            let mut moves = 0u32;
            let mut run_storage = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                let mut moved = 0;
                for (cell, (from, to)) in pipes.iter().enumerate() {
                    if !awake[cell] {
                        continue;
                    }
                    let mut first = None;
                    from.visit_entries(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, &mut |kind, _| {
                        first = Some(kind.clone());
                        ControlFlow::Break(())
                    })
                    .unwrap();
                    let Some(kind) = first else {
                        awake[cell] = false;
                        continue;
                    };
                    moves += 1;
                    let abort = moves.is_multiple_of(10);
                    let result = (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp } as &mut dyn ServerHost).transaction(|host, tx| {
                        let n =
                            mod_api::transfer(host, from, to, &kind, 8, tx).map_err(|_| 0u64)?;
                        if abort && n > 0 { Err(n) } else { Ok(n) }
                    });
                    moved += result.unwrap_or(0);
                }
                moved
            };
            let (mut ticks, start) = (0, std::time::Instant::now());
            while run_storage(game, lp) > 0 && ticks < 2000 {
                ticks += 1;
            }
            let busy = (ticks, start.elapsed());
            let start = std::time::Instant::now();
            for _ in 0..200 {
                run_storage(game, lp);
            }
            report("STORAGE, sleeping when empty", busy, start.elapsed());
            assert_eq!(total(game, lp), before, "STORAGE: every item is still there");
            assert!(game.transactions.is_empty());
        });
        });
    });
}

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;
