use mod_api::BlockEntityRef;
use mod_api::BlockEntityScope;
use mod_api::ServerHost;
use mod_api::{
    BlockEdit, BlockEntityLoadAdditionalEvent, BlockEntityPart, BlockEntitySaveAdditionalEvent,
    BlockEntityTickEvent, BlockPart, BlockRun, BlockUpdateFlags, Direction, EntityJoinLevelEvent,
    Flow, Hooks, HostTransaction, ItemResource, ItemSpawnEvent, LevelHost, ModEntry,
    NeighborNotifyEvent, Registrar, STORAGE,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Compound;
use sunrise_core::nbt::JavaString;
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::server_side::native_hooks_server::block_entity_tick::{
    Loan, ResidentBlockEntityAccess,
};
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::TryIntoApi;
use sunrise_gameplay_common::game::native_hooks::block_entity_on_load::BlockEntityOnLoadGameExt1;
use sunrise_items::items::ItemStack;
use sunrise_level::block_entities::Pos;
use sunrise_level::containers::BlockEntity;
use sunrise_level::{
    chunk::Chunk,
    containers::{ModBlockEntity, ModBlockEntityFields, ModContainer},
};
use sunrise_sim::motion::PlayerMotion;
use sunrise_world::registry::BlockStateId;
use {
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game_at,
};

pub(crate) const POS: Pos = (1, 64, 1);

fn live_items(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<(u32, &sunrise_sim::entities::ItemEntity)> {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter_map(|(key, item)| {
            let base = lp.common.lv.store.base(key)?;
            (!base.is_removed()).then_some((base.id.get(), item))
        })
        .collect()
}
pub(crate) const CHUNK: (i32, i32) = (0, 0);
pub(crate) const AT: [i32; 3] = [POS.0, POS.1, POS.2];
pub(crate) const KIND: &str = "view_tick:subscribed";
pub(crate) const UNSUBSCRIBED: &str = "view_tick:unsubscribed";
pub(crate) const MACHINE: &str = "view_tick:machine";
pub(crate) const CONTAINER_MACHINE: &str = "view_tick:container_machine";
pub(crate) const UNSUBSCRIBED_MACHINE: &str = "view_tick:unsubscribed_machine";
pub(crate) const IMPLICIT: &str = "view_tick:implicit";
pub(crate) const IMPLICIT_MACHINE: &str = "view_tick:implicit_machine";
pub(crate) const MEAL: &str = "view_tick:meal";
pub(crate) const MEAL_MACHINE: &str = "view_tick:meal_machine";

pub(crate) fn row(kind: &str, value: i32) -> BlockEntity {
    BlockEntity::Mod(Box::new(ModBlockEntity::new(
        kind.into(),
        ModBlockEntityFields {
            data: vec![value],
            ..Default::default()
        },
    )))
}

pub(crate) fn place_subject(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
) -> BlockEntityRef {
    lp.common
        .lv
        .world
        .chunks
        .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
    let block_id = match kind {
        UNSUBSCRIBED => UNSUBSCRIBED_MACHINE,
        IMPLICIT => IMPLICIT_MACHINE,
        MEAL => MEAL_MACHINE,
        _ => MACHINE,
    };
    let block = game.pack.assets.registry.default_state(block_id).unwrap();
    lp.common.lv.world.set(POS.0, POS.1, POS.2, block).unwrap();
    lp.common.lv.world.block_entities.insert(POS, row(kind, 23));
    lp.common.lv.world.modified.clear();
    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
    game.block_entity(lp, level, [POS.0, POS.1, POS.2]).unwrap()
}

pub(crate) fn access<'a, 'g>(
    game: &'a mut sunrise_gameplay::game::ServerGame<'g>,
    lp: &'a mut sunrise_gameplay::game::server_side::ServerTurn,
    subject: BlockEntityRef,
) -> ResidentBlockEntityAccess<'a, 'g> {
    ResidentBlockEntityAccess::new(lp, game, Some(subject), Loan::Tick(None))
}

pub(crate) fn enable_block_ticks(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common
        .pl
        .player
        .set_live(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            sunrise_core::geometry::Vec3::new(8.5, 65.0, 8.5),
        ));
    game.update_chunk_tickets(lp);
}

#[test]
#[ignore = "daily"]
fn retaking_the_view_checks_the_instance_and_state() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::retaking_the_view_checks_the_instance_and_state";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_RETAKE", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            // Enter through the real dispatched Part, then change the block through its Host.
            game.options.dedicated = Some(Vec::new());
            place_subject(game, lp, KIND);
            enable_block_ticks(game, lp);
            *effects.retake.lock().unwrap() = Retake::Requested;
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            assert_eq!(
                *effects.retake.lock().unwrap(),
                Retake::Observed {
                    before: 23,
                    after: None,
                }
            );

            // Raw writes can also leave the row present on an incompatible block, and
            // replacing it at the same position must not resurrect the original loan.
            let subject = place_subject(game, lp, KIND);
            let unlit = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let lit = sunrise_gameplay_common::game::native_hooks::with_property(
                game.pack.assets.registry,
                unlit,
                "lit",
                "true",
            )
            .unwrap();
            assert_ne!(lit, unlit);
            let unlit_api = unlit.try_into_api().unwrap();
            let lit_api = lit.try_into_api().unwrap();
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            let mut access = access(game, lp, subject);
            let mut scope = BlockEntityScope::new(&mut access);
            assert_eq!(
                scope.with_view(|view| (view.data_slots()[0], view.state())),
                Some((23, unlit_api))
            );
            let host = scope.host();
            let level = subject.level();
            let pos = subject.position(host).unwrap();
            access
                .at
                .lp
                .common
                .lv
                .world
                .set(pos[0], pos[1], pos[2], lit)
                .unwrap();
            assert_eq!(
                BlockEntityScope::new(&mut access)
                    .with_view(|view| (view.data_slots()[0], view.state())),
                Some((23, lit_api))
            );
            access
                .at
                .lp
                .common
                .lv
                .world
                .set(pos[0], pos[1], pos[2], glass)
                .unwrap();
            assert_eq!(
                access.at.g.block_entity(access.at.lp, level, pos),
                Some(subject)
            );
            assert_eq!(BlockEntityScope::new(&mut access).with_view(|_| ()), None);
            access
                .at
                .lp
                .common
                .lv
                .world
                .set(pos[0], pos[1], pos[2], lit)
                .unwrap();
            assert_eq!(
                BlockEntityScope::new(&mut access).with_view(|view| view.state()),
                Some(lit_api)
            );
            access.at.lp.common.lv.world.block_entities.remove(&POS);
            assert_eq!(BlockEntityScope::new(&mut access).with_view(|_| ()), None);
            access
                .at
                .lp
                .common
                .lv
                .world
                .block_entities
                .insert(POS, row(KIND, 99));
            assert_eq!(BlockEntityScope::new(&mut access).with_view(|_| ()), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn read_only_and_noop_loans_do_not_journal_or_dirty() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::read_only_and_noop_loans_do_not_journal_or_dirty";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_NOOP", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let result: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert_eq!(view.data_slots(), [23]);
                        assert!(!view.set_data_slot(0, 23));
                        assert!(!view.set_data_slot(1, 24));
                        assert!(!view.set_data_slots(&[23]));
                    })
                    .unwrap();
                assert_eq!(game.journal_kept(), (0, 0));
                Ok(())
            });
            assert_eq!(result, Ok(()));
            assert!(lp.common.lv.world.modified.is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_scope_transaction_aborts_subject_and_dropped_item_edits_together() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::a_scope_transaction_aborts_subject_and_dropped_item_edits_together";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_ABORT", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            game.spawn_item(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stone", 5),
                [1.0, 64.0, 1.0],
                [0.0; 3],
                0,
            );
            let drop_id = live_items(lp)[0].0;
            let item = game
                .item_entity(lp, game.entity(lp, drop_id).unwrap())
                .unwrap();
            let count = item
                .with_stack(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    |stack| stack.count(),
                )
                .unwrap();
            lp.common.lv.world.modified.clear();
            let mut access = access(game, lp, subject);
            let mut scope = BlockEntityScope::new(&mut access);
            let result: Result<(), mod_api::TransactionError<()>> =
                scope.transaction(|scope, _| {
                    scope
                        .with_view(|mut view| {
                            assert!(view.set_data_slot(0, 24));
                            assert!(view.set_nbt("recipe".into(), Some(Tag::Int(6))));
                        })
                        .ok_or(())?;
                    let host = scope.host();
                    let rest = item
                        .with_stack(host, |stack| stack.project())
                        .flatten()
                        .unwrap()
                        .shrink(1);
                    assert!(item.set_stack(host, rest).unwrap());
                    assert_eq!(
                        item.with_stack(host, |stack| stack.count()),
                        Some(count - 1)
                    );
                    scope
                        .with_view(|view| assert_eq!(view.data_slots(), [24]))
                        .ok_or(())?;
                    Err(())
                });
            assert_eq!(result, Err(mod_api::TransactionError::Aborted(())));
            scope
                .with_view(|view| {
                    assert_eq!(view.data_slots(), [23]);
                    assert!(view.nbt().is_empty());
                })
                .unwrap();
            assert_eq!(
                item.with_stack(scope.host(), |stack| stack.count()),
                Some(count)
            );
        });
    });
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum Retake {
    #[default]
    Off,
    Requested,
    Observed {
        before: i32,
        after: Option<i32>,
    },
}

#[test]
#[ignore = "daily"]
fn aborted_block_entity_edits_preserve_a_queued_client_update() {
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
    use sunrise_sim::lan::{Out, PlayerSender};
    use {
        sunrise_gameplay::game::native_entity_refs::tests::fixture_root,
        sunrise_gameplay::game::native_guest_turn_tests::with_guests_at,
    };

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::aborted_block_entity_edits_preserve_a_queued_client_update";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_SYNC", &["run"]) {
        return;
    }

    const MACHINE: &str = "view_tick_update:machine";
    struct Machine;
    #[mod_api::__subscriptions]
    impl Hooks for Machine {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.block_entity_type("machine").blocks(&[MACHINE]).build();
        }

        fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
            event
                .register(mod_api::Block::new(MACHINE, "minecraft:stone").with_item(false))
                .unwrap();
        }
    }

    let mods: mod_api::Mods = vec![ModEntry::new("view_tick_update", Box::new(Machine))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let root =
            sunrise_gameplay_common::game::mods::content_root(&fixture_root(), &Default::default())
                .unwrap();
        with_guests_at(root.prepared().to_owned(), |game| {
            game.with_turn(|game, lp| {
                let hub = &mut game.server.lan.as_mut().unwrap().hub;
                let kind = hub
                    .registry_id("minecraft:block_entity_type", MACHINE)
                    .unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                hub.update_guest(12, |guest| {
                    guest.sender = PlayerSender::new(tx, Arc::default());
                    guest.sent_chunks.insert(CHUNK);
                })
                .unwrap();
                let received_tags = || {
                    rx.try_iter()
                        .filter_map(|out| {
                            let Out::Packet(body) = out else {
                                return None;
                            };
                            let mut reader = Reader::new(&body);
                            let id = reader.varint().unwrap();
                            let Clientbound::BlockEntityData(packet) =
                                Clientbound::decode(id, reader.rest()).unwrap()
                            else {
                                return None;
                            };
                            assert_eq!(packet.pos, AT);
                            assert_eq!(packet.kind, kind);
                            Some(packet.tag)
                        })
                        .collect::<Vec<_>>()
                };

                let registry = game.pack.assets.registry;
                let machine = registry.default_state(MACHINE).unwrap();
                let replacement = registry
                    .default_state("minecraft:glass")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                for replace in [false, true] {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
                    lp.common
                        .lv
                        .world
                        .set(POS.0, POS.1, POS.2, machine)
                        .unwrap();
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert(POS, row(MACHINE, 23));
                    // Discard setup changes; the first broadcast must use the sync queued below.
                    lp.common.lv.world.block_log.as_mut().unwrap().clear();
                    let subject = game.block_entity(lp, level, AT).unwrap();
                    let waiting = Compound::from([("effect".into(), Tag::Int(7))]);
                    let mut tick = access(game, lp, subject);
                    let mut scope = BlockEntityScope::new(&mut tick);
                    scope
                        .with_view(|mut view| view.set_client_update_fields(waiting.clone()))
                        .unwrap();
                    assert_eq!(subject.sync(scope.host()), Ok(()));

                    let result: Result<(), mod_api::TransactionError<()>> =
                        scope.transaction(|scope, _| {
                            if replace {
                                // The first write captures the row through the world, not a ticker loan.
                                assert_eq!(
                                    level.set_block(
                                        scope.host(),
                                        AT,
                                        replacement,
                                        BlockUpdateFlags::KNOWN_SHAPE
                                    ),
                                    Ok(true)
                                );
                                assert_eq!(scope.with_view(|_| ()), None);
                            } else {
                                scope
                                    .with_view(|mut view| {
                                        view.set_client_update_fields(Compound::from([(
                                            "effect".into(),
                                            Tag::Int(9),
                                        )]));
                                    })
                                    .unwrap();
                            }
                            Err(())
                        });
                    assert_eq!(result, Err(mod_api::TransactionError::Aborted(())));

                    let (_, server) =
                        sunrise_gameplay_common::game::SideGame::common_and_state_mut(game);
                    server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .broadcast_changes(lp.lv.hub_level(), &mut lp.common.lv.world);
                    assert_eq!(
                        received_tags(),
                        [Tag::Compound(waiting)],
                        "replace={replace}"
                    );

                    // A later sync of the restored entity must not replay either batch.
                    assert_eq!(
                        subject.sync(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        }),
                        Ok(())
                    );
                    let (_, server) =
                        sunrise_gameplay_common::game::SideGame::common_and_state_mut(game);
                    server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .broadcast_changes(lp.lv.hub_level(), &mut lp.common.lv.world);
                    assert!(received_tags().is_empty(), "replace={replace}");
                }
            })
        });
    });
}

pub(crate) fn check_edit_then_replace(commit: bool, observer: Option<ModEntry>) {
    with_ticker_mods(observer, |game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let original = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let replacement = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            let replacement_state = replacement.try_into_api().unwrap();
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    original.0,
                    Arc::new(ModContainer {
                        slots: 2,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            let taken = ItemStack::new("minecraft:diamond", 1);
            let left = ItemStack::new("minecraft:iron_ingot", 1);
            let BlockEntity::Mod(row) = lp.common.lv.world.block_entities.get_mut(&POS).unwrap()
            else {
                panic!("expected a mod container");
            };
            row.items = vec![Some(taken.clone()), Some(left.clone())];
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            bind_local_player(game, lp, 20, 123);
            let player = game.player(lp, 123).unwrap();
            lp.common.pl.selected = 0;
            assert!(lp.common.pl.inventory[0].is_none());

            let mut access = access(game, lp, subject);
            let mut scope = BlockEntityScope::new(&mut access);
            let result = scope.transaction(|scope, _| {
                let (level, pos, stack) = scope
                    .with_view(|mut view| {
                        let stack = view.item_slot(0).unwrap().to_owned().unwrap();
                        assert_eq!(view.set_item_slot(0, None), Ok(true));
                        (view.level(), view.position(), stack)
                    })
                    .unwrap();
                let host = scope.host();
                player.set_inventory_slot(host, 0, Some(stack)).unwrap();
                // The child keeps the row it removed; the parent has the earlier snapshot.
                host.transaction(|host, _| {
                    assert_eq!(
                        level.set_block(
                            host,
                            pos,
                            replacement_state,
                            BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::KNOWN_SHAPE
                        ),
                        Ok(true)
                    );
                    Ok::<(), ()>(())
                })
                .unwrap();
                assert_eq!(scope.with_view(|_| ()), None);
                if commit { Ok(()) } else { Err(()) }
            });
            assert_eq!(
                result,
                commit
                    .then_some(())
                    .ok_or(mod_api::TransactionError::Aborted(()))
            );
            assert_eq!(
                scope.with_view(|view| view.handle()),
                (!commit).then_some(subject)
            );
            game.flush_spill(lp);

            if commit {
                assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), replacement);
                assert!(lp.common.lv.world.block_entities.get(&POS).is_none());
                assert_eq!(lp.common.pl.inventory[0], Some(taken));
                let drops = live_items(lp);
                let [(_, drop)] = drops.as_slice() else {
                    panic!("expected exactly the item left in the replaced container");
                };
                assert_eq!(drop.stack, left);
            } else {
                assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), original);
                assert_eq!(
                    lp.common.lv.world.block_entities.get(&POS).unwrap().slots(),
                    [Some(taken), Some(left)]
                );
                assert!(lp.common.pl.inventory[0].is_none());
                assert!(live_items(lp).is_empty());
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn edit_then_replace_commit_spills_only_the_remaining_contents() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::edit_then_replace_commit_spills_only_the_remaining_contents";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_REMOVAL", &["run"]) {
        return;
    }
    #[derive(Debug, PartialEq)]
    enum Seen {
        Join { row_present: bool },
        Spawn,
        Neighbor { row_present: bool },
    }
    struct Listener(Arc<Mutex<Vec<Seen>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:item" {
                let level = host.level("minecraft:overworld").unwrap();
                self.0.lock().unwrap().push(Seen::Join {
                    row_present: host.block_entity(level, AT).is_some(),
                });
            }
            Flow::Continue
        }
        fn item_spawn(&self, _: &mut dyn ServerHost, _: &mut ItemSpawnEvent<'_>) {
            self.0.lock().unwrap().push(Seen::Spawn);
        }
        fn neighbor_notify(&self, host: &dyn LevelHost, e: &mut NeighborNotifyEvent) -> Flow {
            if e.pos == mod_api::BlockPos::new(POS.0, POS.1, POS.2) {
                self.0.lock().unwrap().push(Seen::Neighbor {
                    row_present: host.block_entity(AT).is_some(),
                });
            }
            Flow::Continue
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let observer = ModEntry::new("removal_order", Box::new(Listener(observed.clone())));
    check_edit_then_replace(true, Some(observer));
    assert_eq!(
        *observed.lock().unwrap(),
        [
            Seen::Join { row_present: true },
            Seen::Spawn,
            Seen::Neighbor { row_present: false },
        ]
    );
}

#[test]
#[ignore = "daily"]
fn edit_then_replace_abort_restores_the_original_contents() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::edit_then_replace_abort_restores_the_original_contents";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_REMOVAL_ABORT", &["run"]) {
        return;
    }
    check_edit_then_replace(false, None);
}

#[test]
#[ignore = "daily"]
fn reentrant_removal_does_not_spill_the_same_saved_pot_twice() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::reentrant_removal_does_not_spill_the_same_saved_pot_twice";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_REENTRANT_REMOVAL", &["run"]) {
        return;
    }

    struct Listener(std::sync::atomic::AtomicBool);
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:item" && !self.0.swap(true, Ordering::Relaxed) {
                let level = host.level("minecraft:overworld").unwrap();
                // Re-place a pot and remove it while the first pot is spilling its contents.
                let pot = level.block_state(host, [2, 64, 1]).unwrap();
                assert_eq!(
                    level.set_block(host, AT, pot, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                assert!(level.remove_block(host, AT, false));
            }
            Flow::Continue
        }
    }

    let mods: mod_api::Mods = vec![ModEntry::new(
        "removal_reentry",
        Box::new(Listener(false.into())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                use sunrise_core::nbt::Tag;

                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let pot = registry.default_state("minecraft:decorated_pot").unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(POS.0, POS.1, POS.2, pot).unwrap();
                lp.common.lv.world.set(2, 64, 1, pot).unwrap();
                let stock = ItemStack::new("minecraft:diamond", 64);
                let item = sunrise_sim::save::item_to_nbt(&stock, game.res.items());
                sunrise_gameplay_common::game::spill_common::put_saved_entity(
                    &mut lp.common.lv.world,
                    AT,
                    Tag::compound([
                        ("id", Tag::String("minecraft:decorated_pot".into())),
                        ("x", Tag::Int(POS.0)),
                        ("y", Tag::Int(POS.1)),
                        ("z", Tag::Int(POS.2)),
                        ("item", item),
                    ]),
                );
                let level = game.level(lp, "minecraft:overworld").unwrap();
                game.storage_scope(lp, |game, lp, _| {
                    assert_eq!(
                        game.level_set_block(lp, level, AT, stone, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    ((), true)
                });
                game.flush_spill(lp);

                assert_eq!(
                    lp.common.lv.world.block(POS.0, POS.1, POS.2),
                    lp.common.lv.world.air
                );
                assert!(crate::game::spill_common::saved_entity(&lp.common.lv.world, AT).is_none());
                assert!(live_items(lp).len() > 1);
                assert!(
                    live_items(lp)
                        .iter()
                        .all(|(_, drop)| drop.stack.item == stock.item)
                );
                let spilled: u32 = live_items(lp)
                    .iter()
                    .map(|(_, drop)| drop.stack.count)
                    .sum();
                assert_eq!(spilled, 64);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn spill_join_keeps_the_replacement_furnace_and_its_contents() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::spill_join_keeps_the_replacement_furnace_and_its_contents";
    const CASE: &str = "SUNRISE_RESIDENT_VIEW_REPLACEMENT_FURNACE";
    if run_fresh_cases(NAME, CASE, &["stone", "furnace"]) {
        return;
    }
    let outer_requested_furnace = std::env::var(CASE).unwrap() == "furnace";

    const LABEL: &str = "Restocked furnace";
    struct Listener {
        replacement: Arc<Mutex<Option<BlockEntityRef>>>,
        lock: Compound,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:item" {
                let level = host.level("minecraft:overworld").unwrap();
                let furnace = host.block_state_id("minecraft:furnace").unwrap();
                if level.block_state(host, AT) == Some(furnace) {
                    // Leave and then restore the state the outer write is setting.
                    let stone = host.block_state_id("minecraft:stone").unwrap();
                    assert_eq!(
                        level.set_block(host, AT, stone, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                }
                assert_eq!(
                    level.set_block(host, AT, furnace, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                let replacement = host.block_entity(level, AT).unwrap();
                let storage = level
                    .capability(host, &STORAGE, AT, Some(Direction::Up))
                    .unwrap();
                let stock = ItemStack::new("minecraft:raw_iron", 1)
                    .try_into_api()
                    .unwrap();
                host.transaction(|host, tx| {
                    assert_eq!(
                        storage.insert(host, tx, &ItemResource::of(&stock), 7),
                        Ok(7)
                    );
                    assert_eq!(replacement.set_name(host, Some(LABEL)), Ok(true));
                    assert_eq!(
                        replacement.set_lock(host, Some(self.lock.clone())),
                        Ok(true)
                    );
                    Ok::<_, ()>(())
                })
                .unwrap();
                *self.replacement.lock().unwrap() = Some(replacement);
            }
            Flow::Continue
        }
    }

    let replacement = Arc::new(Mutex::new(None));
    let lock = Compound::from([("items".into(), Tag::String("minecraft:stick".into()))]);
    let mods = vec![ModEntry::new(
        "removal_replacement",
        Box::new(Listener {
            replacement: replacement.clone(),
            lock: lock.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let chest = registry.default_state("minecraft:chest").unwrap();
                let furnace = registry.default_state("minecraft:furnace").unwrap();
                lp.common.lv.world.set(POS.0, POS.1, POS.2, chest).unwrap();
                let spilled = ItemStack::new("minecraft:diamond", 1);
                let mut row = BlockEntity::for_block("minecraft:chest").unwrap();
                row.slots_mut()[0] = Some(spilled.clone());
                lp.common.lv.world.block_entities.insert(POS, row);
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let original = game.block_entity(lp, level, AT).unwrap();
                let chest_lock =
                    Compound::from([("items".into(), Tag::String("minecraft:apple".into()))]);
                assert_eq!(
                    original.set_lock(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(chest_lock)
                    ),
                    Ok(true)
                );

                // With stone in place during the spill, the listener installs the furnace
                // over the still-resident chest row and its saved tag.
                let requested = if outer_requested_furnace {
                    furnace
                } else {
                    registry.default_state("minecraft:stone").unwrap()
                };
                assert_eq!(
                    game.level_set_block(lp, level, AT, requested, BlockUpdateFlags::NONE),
                    Ok(outer_requested_furnace)
                );

                let replacement = replacement
                    .lock()
                    .unwrap()
                    .expect("listener installed a furnace");
                assert_ne!(replacement, original);
                assert_eq!(game.block_entity(lp, level, AT), Some(replacement));
                assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), furnace);
                let row = lp.common.lv.world.block_entities.get(&POS).unwrap();
                assert!(matches!(row, BlockEntity::Furnace(_)));
                assert_eq!(
                    row.slots(),
                    [Some(ItemStack::new("minecraft:raw_iron", 7)), None, None]
                );
                assert_eq!(
                    replacement
                        .name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some(LABEL)
                );
                assert_eq!(
                    replacement.lock(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(&lock)
                );
                let drops = live_items(lp);
                let [(_, spilled_drop)] = drops.as_slice() else {
                    panic!("expected exactly one drop, from the original chest");
                };
                assert_eq!(spilled_drop.stack, spilled);

                let scratch = tempfile::tempdir().unwrap();
                let save_root = scratch.path().to_owned();
                let shape = lp.common.lv.world.shape;
                let save = sunrise_sim::save::SaveDir::new(
                    save_root.clone(),
                    shape,
                    Some(game.res.shared_items()),
                );
                let chunks =
                    game.with_entities(lp, [lp.common.lv.world.chunks.get(&CHUNK).unwrap()]);
                save.save(&chunks, registry, game.res.biomes()).unwrap();
                drop(save);

                let mut loaded = sunrise_sim::save::SaveDir::new(save_root, shape, None)
                    .load(CHUNK.0, CHUNK.1, registry, game.res.biomes())
                    .unwrap();
                lp.common.lv.world.install_chunk_block_entities(&mut loaded);
                lp.common.lv.world.chunks.insert(CHUNK, Arc::new(loaded));
                let reloaded = game.block_entity(lp, level, AT).unwrap();
                assert_eq!(
                    reloaded.lock(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(&lock)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn strict_bulk_replacement_aborts_the_block_handle_and_inventory_together() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::strict_bulk_replacement_aborts_the_block_handle_and_inventory_together";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_STRICT_ABORT", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let subject = place_subject(game, lp, KIND);
            let original = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    original.0,
                    Arc::new(ModContainer {
                        slots: 1,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            let stack = ItemStack::new("minecraft:diamond", 7);
            let BlockEntity::Mod(row) = lp.common.lv.world.block_entities.get_mut(&POS).unwrap()
            else {
                panic!("expected a mod container");
            };
            row.items = vec![Some(stack.clone())];
            let edit = BlockEdit {
                palette: vec![chest.try_into_api().unwrap()],
                filters: Vec::new(),
                runs: vec![BlockRun {
                    x: POS.0,
                    y: POS.1,
                    z: POS.2,
                    height: 1,
                    surface: None,
                    block: 0,
                    only: None,
                }],
            };
            lp.common.lv.world.block_log = Some(Vec::new());
            let mut access = access(game, lp, subject);
            let mut scope = BlockEntityScope::new(&mut access);
            let result: Result<(), mod_api::TransactionError<()>> = scope.transaction(|tick, _| {
                tick.with_view(|mut view| assert_eq!(view.set_item_slot(0, None), Ok(true)))
                    .unwrap();
                let host = tick.host();
                let level = host.level("minecraft:overworld").unwrap();
                assert_eq!(level.edit_blocks(host, &edit), Ok(1));
                assert_ne!(host.block_entity(level, AT), Some(subject));
                assert!(host.block_entity(level, AT).is_some());
                Err(())
            });
            assert_eq!(result, Err(mod_api::TransactionError::Aborted(())));
            let level = game.level(lp, "minecraft:overworld").unwrap();
            assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), original);
            assert_eq!(game.block_entity(lp, level, AT), Some(subject));
            assert_eq!(
                lp.common.lv.world.block_entities.get(&POS).unwrap().slots(),
                [Some(stack)]
            );
            assert!(live_items(lp).is_empty());
            assert!(lp.common.lv.world.bulk_log.is_empty());
            assert!(lp.common.lv.world.modified.is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn strict_bulk_commit_publishes_whole_chunks_without_drops() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::strict_bulk_commit_publishes_whole_chunks_without_drops";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_STRICT_COMMIT", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let subject = place_subject(game, lp, KIND);
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let edit = BlockEdit {
                palette: vec![chest.try_into_api().unwrap()],
                filters: Vec::new(),
                runs: vec![BlockRun {
                    x: POS.0,
                    y: POS.1,
                    z: POS.2,
                    height: 1,
                    surface: None,
                    block: 0,
                    only: None,
                }],
            };
            lp.common.lv.world.block_log = Some(Vec::new());
            let level = game.level(lp, "minecraft:overworld").unwrap();
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    level.edit_blocks(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &edit
                    ),
                    Ok(1)
                );
                assert!(lp.common.lv.world.bulk_log.is_empty());
                ((), true)
            });
            assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), chest);
            let resident = game.block_entity(lp, level, AT).unwrap();
            assert_ne!(resident, subject);
            assert!(matches!(
                lp.common.lv.world.block_entities.get(&POS),
                Some(BlockEntity::Chest(_))
            ));
            assert!(live_items(lp).is_empty());
            assert!(lp.common.lv.world.bulk_log.contains(&CHUNK));
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn ordinary_replacement_between_strict_edits_uses_its_own_resident_row() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::ordinary_replacement_between_strict_edits_uses_its_own_resident_row";
    const CASE: &str = "SUNRISE_RESIDENT_STRICT_ORDER";
    if run_fresh_cases(NAME, CASE, &["ordinary_first", "strict_first"]) {
        return;
    }
    let strict_first = std::env::var(CASE).as_deref() == Ok("strict_first");
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let subject = place_subject(game, lp, KIND);
            let original = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let registry = game.pack.assets.registry;
            let chest = registry.default_state("minecraft:chest").unwrap();
            let glass = registry.default_state("minecraft:glass").unwrap();
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let edit = BlockEdit {
                palette: vec![chest.try_into_api().unwrap()],
                filters: Vec::new(),
                runs: vec![BlockRun {
                    x: POS.0,
                    y: POS.1,
                    z: POS.2,
                    height: 1,
                    surface: None,
                    block: 0,
                    only: None,
                }],
            };
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    original.0,
                    Arc::new(ModContainer {
                        slots: 1,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            let original_stack = ItemStack::new("minecraft:diamond", 1);
            let chest_stack = ItemStack::new("minecraft:iron_ingot", 1);
            let BlockEntity::Mod(row) = lp.common.lv.world.block_entities.get_mut(&POS).unwrap()
            else {
                panic!("expected mod container");
            };
            row.items = vec![Some(original_stack.clone())];
            lp.common.lv.world.block_log = Some(Vec::new());

            let last_chest = game.storage_scope(lp, |game, lp, _| {
                if strict_first {
                    assert_eq!(
                        level.edit_blocks(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            &edit
                        ),
                        Ok(1)
                    );
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .get_mut(&POS)
                        .unwrap()
                        .slots_mut()[0] = Some(chest_stack.clone());
                }
                assert_eq!(
                    game.level_set_block(lp, level, AT, glass, BlockUpdateFlags::KNOWN_SHAPE),
                    Ok(true)
                );
                assert_eq!(
                    level.edit_blocks(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        &edit
                    ),
                    Ok(1)
                );
                let last_chest = game.block_entity(lp, level, AT).unwrap();
                assert_ne!(last_chest, subject);
                (last_chest, true)
            });

            assert_eq!(lp.common.lv.world.block(POS.0, POS.1, POS.2), chest);
            assert_eq!(game.block_entity(lp, level, AT), Some(last_chest));
            assert!(
                lp.common
                    .lv
                    .world
                    .block_entities
                    .get(&POS)
                    .unwrap()
                    .slots()
                    .iter()
                    .all(Option::is_none)
            );
            assert!(lp.common.lv.world.bulk_log.contains(&CHUNK));
            let drops = live_items(lp);
            let [(_, drop)] = drops.as_slice() else {
                panic!("one ordinary spill, none from strict")
            };
            assert_eq!(
                drop.stack,
                if strict_first {
                    chest_stack
                } else {
                    original_stack
                }
            );
        });
    });
}

#[derive(Clone, Default)]
pub(crate) struct Effects {
    pub(crate) notices: Arc<AtomicU32>,
    pub(crate) ticks: Arc<AtomicU32>,
    pub(crate) loaded_items: Arc<Mutex<Option<Tag>>>,
    pub(crate) saved_items: Arc<Mutex<Option<Tag>>>,
    pub(crate) retake: Arc<Mutex<Retake>>,
    /// The ticker panics after counting its tick.
    pub(crate) panics: Arc<std::sync::atomic::AtomicBool>,
    /// Calls of the meal type's apply hook.
    pub(crate) meal_applies: Arc<AtomicU32>,
    /// The meal's apply hook panics after counting its call.
    pub(crate) meal_apply_panics: Arc<std::sync::atomic::AtomicBool>,
    /// Calls of the meal type's collect hook.
    pub(crate) meal_collects: Arc<AtomicU32>,
    /// The meal's collect hook writes partial output and panics.
    pub(crate) meal_collect_panics: Arc<std::sync::atomic::AtomicBool>,
    /// The meal block entity's data as `set_placed_by` sees it.
    pub(crate) meal_placed: Arc<Mutex<Option<Compound>>>,
}
#[mod_api::sunrise_part]
impl BlockEntityPart for Effects {
    fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
        self.ticks.fetch_add(1, Ordering::Relaxed);
        if self.panics.load(Ordering::Relaxed) {
            panic!("the ticker panics");
        }
        if *self.retake.lock().unwrap() == Retake::Requested {
            let (handle, before) = event
                .subject
                .with_view(|view| (view.handle(), view.data_slots()[0]))
                .unwrap();
            let host = event.subject.host();
            let level = handle.level();
            let pos = handle.position(host).unwrap();
            let glass = host.block_state_id("minecraft:glass").unwrap();
            assert_eq!(
                level.set_block(host, pos, glass, mod_api::BlockUpdateFlags::NONE),
                Ok(true)
            );
            let after = event.subject.with_view(|view| view.data_slots()[0]);
            *self.retake.lock().unwrap() = Retake::Observed { before, after };
        } else {
            let _ = event.subject.with_view(|mut view| view.set_data_slot(0, 1));
        }
    }

    fn block_entity_load_additional(&self, event: &mut BlockEntityLoadAdditionalEvent<'_>) {
        *self.loaded_items.lock().unwrap() = event.tag.get_str("Items").cloned();
    }

    fn block_entity_save_additional(
        &self,
        _: &dyn LevelHost,
        event: &mut BlockEntitySaveAdditionalEvent<'_>,
    ) {
        *self.saved_items.lock().unwrap() = event.tag.get_str("Items").cloned();
    }
}
#[mod_api::sunrise_part]
impl BlockPart for Effects {
    fn contents_changed(&self, _: &mut dyn ServerHost, event: &mut mod_api::ContentsChangedEvent) {
        if event.pos == mod_api::BlockPos::new(POS.0, POS.1, POS.2) {
            self.notices.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut mod_api::SetPlacedByEvent<'_>) {
        *self.meal_placed.lock().unwrap() = host
            .block_entity(event.level, event.pos)
            .and_then(|entity| entity.data(host));
    }
}
#[mod_api::__subscriptions]
impl Hooks for Effects {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let kind = r
            .block_entity_type("subscribed")
            .blocks(&[MACHINE, CONTAINER_MACHINE])
            .build();
        r.block_entity_part(&kind, self.clone()).unwrap();
        r.block_entity_type("unsubscribed")
            .blocks(&[UNSUBSCRIBED_MACHINE])
            .build();
        r.block_entity_type("implicit")
            .blocks(&[IMPLICIT_MACHINE])
            .implicit_component("Energy", "test:energy")
            .implicit_component("CustomName", "minecraft:custom_name")
            .build();
        let meal_applies = self.meal_applies.clone();
        let apply_panics = self.meal_apply_panics.clone();
        let collects = self.meal_collects.clone();
        let collect_panics = self.meal_collect_panics.clone();
        r.block_entity_type("meal")
            .blocks(&[MEAL_MACHINE])
            .apply_implicit_components(
                move |_: &dyn LevelHost,
                      event: &mut mod_api::ApplyImplicitComponentsEvent<'_, '_>| {
                    meal_applies.fetch_add(1, Ordering::Relaxed);
                    if apply_panics.load(Ordering::Relaxed) {
                        panic!("the meal apply panics");
                    }
                    let Some(Tag::Compound(mut slot)) = event.components.get("test:meal").cloned()
                    else {
                        return;
                    };
                    slot.insert("Slot".into(), Tag::Byte(6));
                    event.data.insert(
                        "Inventory".into(),
                        Tag::compound([
                            ("Size", Tag::Int(9)),
                            ("Items", Tag::List(vec![Tag::Compound(slot)])),
                        ]),
                    );
                },
            )
            .collect_implicit_components(
                move |event: &mod_api::CollectImplicitComponentsEvent<'_>,
                      output: &mut mod_api::ImplicitComponentOutput| {
                    collects.fetch_add(1, Ordering::Relaxed);
                    if collect_panics.load(Ordering::Relaxed) {
                        output.set("test:meal", Tag::Int(0));
                        panic!("the meal collect panics");
                    }
                    let Some(Tag::Compound(inventory)) = event.data.get_str("Inventory") else {
                        return;
                    };
                    let Some(Tag::List(items)) = inventory.get_str("Items") else {
                        return;
                    };
                    let meal = items.iter().find_map(|item| match item {
                        Tag::Compound(slot) if slot.get_str("Slot") == Some(&Tag::Byte(6)) => {
                            Some(slot)
                        }
                        _ => None,
                    });
                    if let Some(slot) = meal {
                        let mut value = slot.clone();
                        value.remove(&JavaString::from("Slot"));
                        output.set("test:meal", Tag::Compound(value));
                    }
                },
            )
            .remove_components_from_tag(&["Inventory"])
            .build();
        let meal_machine = r.block_key(MEAL_MACHINE);
        r.block_part(meal_machine, self.clone());
        let container_machine = r.block_key(CONTAINER_MACHINE);
        r.block_container(
            &container_machine,
            mod_api::ModContainer {
                slots: 1,
                ..Default::default()
            },
        );
    }

    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        event
            .register(mod_api::Block::new(MACHINE, "minecraft:furnace").with_item(false))
            .unwrap();
        event
            .register(mod_api::Block::new(CONTAINER_MACHINE, "minecraft:furnace").with_item(false))
            .unwrap();
        event
            .register(mod_api::Block::new(UNSUBSCRIBED_MACHINE, "minecraft:stone").with_item(false))
            .unwrap();
        event
            .register(mod_api::Block::new(IMPLICIT_MACHINE, "minecraft:furnace").with_item(true))
            .unwrap();
        event
            .register(mod_api::Block::new(MEAL_MACHINE, "minecraft:furnace").with_item(true))
            .unwrap();
    }
}

pub(crate) fn with_ticker(
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Effects),
) {
    with_ticker_mods(None, test);
}

pub(crate) fn with_ticker_mods(
    observer: Option<ModEntry>,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Effects),
) {
    let effects = Effects::default();
    let mut entries = vec![ModEntry::new("view_tick", Box::new(effects.clone()))];
    entries.extend(observer);
    with_mods_game(entries, || {}, |game| test(game, &effects));
}

/// `entries` installed and a game on the fixture's content root. `before_content` runs once the
/// parts are installed, before the content root is made.
pub(crate) fn with_mods_game(
    entries: Vec<ModEntry>,
    before_content: impl FnOnce(),
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    let mods: mod_api::Mods = entries.into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        before_content();
        let base = sunrise_gameplay::game::native_entity_refs::tests::fixture_root();
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_owned(), test);
    });
}

/// The single-player order: the client loads the pack and bakes the tick tables before its
/// integrated server exists, then the integrated server is built on those same resources and
/// reuses the shared bake. The native Part must still tick there (#6984).
#[test]
#[ignore = "daily"]
fn a_client_loaded_pack_ticks_native_block_entities_on_the_integrated_server() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::a_client_loaded_pack_ticks_native_block_entities_on_the_integrated_server";
    // The fixture installs a process-wide block-entity type table, so it runs in its own process.
    if run_fresh_cases(NAME, "SUNRISE_CLIENT_BAKE_TICK", &["run"]) {
        return;
    }
    use sunrise_gameplay::game::native_entity_refs::tests::load_fixture_server_resources_uncached;
    use sunrise_gameplay_common::game::Options;
    use sunrise_gameplay_common::game::execution_role::ExecutionRole;
    use sunrise_gameplay_common::game::test_fixtures::offline_profiles;
    use sunrise_level::sim_settings::SimSettings;

    let effects = Effects::default();
    let mods: mod_api::Mods = vec![ModEntry::new("view_tick", Box::new(effects.clone()))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let base = sunrise_gameplay::game::native_entity_refs::tests::fixture_root();
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();

        // A client loading a single-player pack: its bake is the client role's.
        let (resources, pack) =
            load_fixture_server_resources_uncached(root.prepared(), ExecutionRole::Client);
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.prepared().to_owned();
        options.execution_role = ExecutionRole::IntegratedServer;
        options.game_dir = Some(std::env::current_dir().unwrap().join("game"));
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &resources,
            pack,
            options,
            SimSettings::default(),
            None,
            offline_profiles,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.native_lifecycle
                .begin_open(Some(mod_api::Authority::IntegratedServer));
            sunrise_gameplay::game::native_entity_refs::tests::resolve_parts(game, lp).unwrap();

            // The server binds its side at world load, then a player places the machine.
            game.bind_server_ticking_states(lp);
            lp.common
                .lv
                .world
                .chunks
                .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let machine = game.pack.assets.registry.default_state(MACHINE).unwrap();
            assert!(
                game.level_set_block(lp, level, AT, machine, BlockUpdateFlags::NONE)
                    .unwrap()
            );
            game.tick_block_entities(lp).unwrap();
            game.tick_block_entities(lp).unwrap();
            assert!(
                effects.ticks.load(Ordering::Relaxed) > 0,
                "the native Part ticked on the integrated server from the client-loaded pack"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_invalid_resident_block_entity_is_not_dispatched() {
    use {
        sunrise_gameplay::game::block_entity_ticks::BlockEntityTick,
        sunrise_gameplay::game::block_entity_ticks::BlockEntityTickSlot,
        sunrise_gameplay_common::game::published_loops::LoopFlow,
    };

    struct Invalidate {
        glass: BlockStateId,
        visited: bool,
    }
    impl BlockEntityTickSlot for Invalidate {
        fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
            assert_eq!(tick.pos, POS);
            self.visited = true;
            // This before-slot's raw write keeps the row and its ticker live.
            tick.lp
                .common
                .lv
                .world
                .set(POS.0, POS.1, POS.2, self.glass)
                .unwrap();
            LoopFlow::Continue
        }
    }

    #[derive(Default)]
    struct ObserveAfter {
        visited: Vec<Pos>,
    }
    impl BlockEntityTickSlot for ObserveAfter {
        fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
            self.visited.push(tick.pos);
        }
    }

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::an_invalid_resident_block_entity_is_not_dispatched";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_INVALID_TICK", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let valid = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            enable_block_ticks(game, lp);
            let mut slots = (
                Invalidate {
                    glass,
                    visited: false,
                },
                ObserveAfter::default(),
            );
            game.tick_block_entities_with(lp, &mut slots).unwrap();
            assert!(slots.0.visited);
            assert!(slots.1.visited.is_empty());
            assert_eq!(effects.ticks.load(Ordering::Relaxed), 0);
            assert_eq!(
                subject
                    .data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                [23]
            );

            lp.common.lv.world.set(POS.0, POS.1, POS.2, valid).unwrap();
            game.tick_block_entities_with(lp, &mut slots.1).unwrap();
            assert_eq!(slots.1.visited, [POS]);
            assert_eq!(effects.ticks.load(Ordering::Relaxed), 1);
            assert_eq!(
                subject
                    .data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                [1]
            );
        });
    });
}

/// A ticker that panics is switched off for the session: its block entity is not ticked again,
/// and `block_entities.tick` calls no after-slot for it from then on, as for a mod that is off
/// (#7314). The tick that panicked had started, so it keeps its after-slot.
#[test]
#[ignore = "daily"]
fn a_poisoned_ticker_has_no_after_slot() {
    use sunrise_gameplay::game::block_entity_ticks::{BlockEntityTick, BlockEntityTickSlot};

    #[derive(Default)]
    struct ObserveAfter {
        visited: Vec<Pos>,
    }
    impl BlockEntityTickSlot for ObserveAfter {
        fn after(&mut self, tick: &mut BlockEntityTick<'_, '_>) {
            self.visited.push(tick.pos);
        }
    }

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::a_poisoned_ticker_has_no_after_slot";
    if run_fresh_cases(NAME, "SUNRISE_POISONED_TICKER_AFTER", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            place_subject(game, lp, KIND);
            enable_block_ticks(game, lp);
            let mut after = ObserveAfter::default();
            effects.panics.store(true, Ordering::Relaxed);
            game.tick_block_entities_with(lp, &mut after).unwrap();
            assert_eq!(effects.ticks.load(Ordering::Relaxed), 1);
            assert_eq!(after.visited, [POS], "the tick that panicked had started");
            let reports = mod_api::__private::take_hook_panics();
            assert_eq!(reports.len(), 1, "{reports:?}");

            effects.panics.store(false, Ordering::Relaxed);
            game.tick_block_entities_with(lp, &mut after).unwrap();
            assert_eq!(
                effects.ticks.load(Ordering::Relaxed),
                1,
                "the poisoned ticker is skipped"
            );
            assert_eq!(
                after.visited,
                [POS],
                "and its block entity has no after-slot"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn invalid_resident_ticker_warns_once_until_a_valid_tick() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::invalid_resident_ticker_warns_once_until_a_valid_tick";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_TICK_WARNING", &["run"]) {
        return;
    }

    struct Capture;
    static WARNINGS: AtomicU32 = AtomicU32::new(0);
    impl log::Log for Capture {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() == log::Level::Warn
                && metadata
                    .target()
                    .ends_with("::native_hooks::block_entity_tick")
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                WARNINGS.fetch_add(1, Ordering::Relaxed);
            }
        }
        fn flush(&self) {}
    }
    log::set_logger(&Capture).unwrap();
    log::set_max_level(log::LevelFilter::Warn);

    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            place_subject(game, lp, KIND);
            enable_block_ticks(game, lp);
            let valid = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            // Bind the valid ticker before leaving an incompatible block under it.
            game.tick_block_entities_with(lp, &mut ()).unwrap();
            for (state, warnings, ticks) in [
                (glass, 1, 1),
                (glass, 1, 1),
                (valid, 1, 2),
                (glass, 2, 2),
                (glass, 2, 2),
            ] {
                lp.common.lv.world.set(POS.0, POS.1, POS.2, state).unwrap();
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(WARNINGS.load(Ordering::Relaxed), warnings);
                assert_eq!(effects.ticks.load(Ordering::Relaxed), ticks);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn ticker_and_handle_setters_require_explicit_set_changed() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::ticker_and_handle_setters_require_explicit_set_changed";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_TICK", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            let notices = &effects.notices;
            let subject = place_subject(game, lp, KIND);
            let machine_state = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    machine_state.0,
                    Arc::new(ModContainer {
                        slots: 1,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            lp.common.lv.world.block_log = Some(Vec::new());
            game.tick_mod_block_entity(lp, POS);
            assert_eq!(
                subject
                    .data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                [1]
            );
            assert!(!lp.common.lv.world.modified.contains(&CHUNK));
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
            assert_eq!(notices.load(Ordering::Relaxed), 0);

            let stack = sunrise_items::items::ItemStack::new("minecraft:stone", 2)
                .try_into_api()
                .unwrap();
            {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(view.set_data_slots(&[10, 20]));
                        assert!(view.set_data_slot(1, 21));
                        assert!(view.set_nbt("recipe".into(), Some(Tag::Int(7))));
                        assert_eq!(view.set_item_slot(0, Some(stack)), Ok(true));
                    })
                    .unwrap();
            }
            assert!(!lp.common.lv.world.modified.contains(&CHUNK));
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
            assert_eq!(notices.load(Ordering::Relaxed), 0);

            assert!(
                subject
                    .set_data_slot(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        0,
                        2
                    )
                    .unwrap()
            );
            assert_eq!(
                subject.set_data_slots(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    vec![3, 4]
                ),
                Ok(true)
            );
            assert_eq!(
                subject
                    .data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                [3, 4]
            );
            assert!(!lp.common.lv.world.modified.contains(&CHUNK));
            assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
            assert_eq!(notices.load(Ordering::Relaxed), 0);

            subject
                .set_changed(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                .unwrap();
            assert!(lp.common.lv.world.modified.contains(&CHUNK));
            assert_eq!(
                notices.load(Ordering::Relaxed),
                1,
                "explicit notice is wired"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_registered_type_without_a_tick_part_is_not_woken_or_changed() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::a_registered_type_without_a_tick_part_is_not_woken_or_changed";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_NO_TICK", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, UNSUBSCRIBED);
            lp.common.lv.world.block_entities.sleep(POS);
            game.tick_mod_block_entity(lp, POS);
            assert_eq!(
                subject
                    .data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                [23]
            );
            assert!(lp.common.lv.world.block_entities.is_asleep(&POS));
            assert!(lp.common.lv.world.modified.is_empty());
            assert_eq!(effects.notices.load(Ordering::Relaxed), 0);
            assert_eq!(effects.ticks.load(Ordering::Relaxed), 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn chunk_save_reloads_reordered_slotless_items() {
    use sunrise_sim::save;

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::chunk_save_reloads_reordered_slotless_items";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_ITEMS_ORDER", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let item = |slot| {
                Tag::compound([
                    ("Slot", Tag::Byte(slot)),
                    ("id", Tag::String("minecraft:stone".into())),
                    ("count", Tag::Int(1)),
                ])
            };
            let initial = Tag::List(vec![item(1), item(0)]);
            let reordered = Tag::List(vec![item(0), item(1)]);
            let write_items = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                               lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                               subject: BlockEntityRef,
                               items: Tag| {
                let mut access = access(game, lp, subject);
                let mut scope = BlockEntityScope::new(&mut access);
                assert_eq!(
                    scope.with_view(|mut view| view.set_nbt("Items".into(), Some(items))),
                    Some(true)
                );
                subject.set_changed(scope.host()).unwrap();
            };
            let save_reload =
                |game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    let snapshots =
                        game.with_entities(lp, [lp.common.lv.world.chunks.get(&CHUNK).unwrap()]);
                    let registry = game.pack.assets.registry;
                    let biomes = game.res.biomes();
                    let encoded = save::encode(&snapshots[0], registry, biomes, game.res.items());
                    save::decode(&encoded, registry, biomes).unwrap()
                };

            write_items(game, lp, subject, initial.clone());
            let mut loaded = save_reload(game, lp);
            assert_eq!(effects.saved_items.lock().unwrap().as_ref(), Some(&initial));
            let BlockEntity::Mod(entity) = &loaded.block_entities[0].1 else {
                panic!("expected slotless mod block entity");
            };
            assert!(entity.items.is_empty());
            assert_eq!(entity.nbt.get_str("Items"), Some(&initial));
            lp.common.lv.world.install_chunk_block_entities(&mut loaded);
            lp.common.lv.world.chunks.insert(CHUNK, Arc::new(loaded));
            lp.common.lv.world.modified.clear();
            let pos = [POS.0, POS.1, POS.2];
            let subject = game
                .block_entity(lp, game.level(lp, lp.common.lv.dim().id()).unwrap(), pos)
                .unwrap();
            game.fire_pending_block_entity_loads(lp);
            assert_eq!(
                effects.loaded_items.lock().unwrap().as_ref(),
                Some(&initial)
            );
            assert_eq!(
                subject
                    .data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .get_str("Items"),
                Some(&initial)
            );
            // Capture a save straight after loading as well: the hook must not sort the rows.
            *effects.saved_items.lock().unwrap() = None;
            let _ = save_reload(game, lp);
            assert_eq!(effects.saved_items.lock().unwrap().as_ref(), Some(&initial));
            write_items(game, lp, subject, reordered.clone());

            let reloaded = save_reload(game, lp);
            let BlockEntity::Mod(entity) = &reloaded.block_entities[0].1 else {
                panic!("expected slotless mod block entity");
            };
            assert!(entity.items.is_empty());
            assert_eq!(entity.nbt.get_str("Items"), Some(&reordered));
        });
    });
}

fn meal_stack() -> ItemStack {
    sunrise_items::item_data::parse_stack(
        r#"{id:"view_tick:meal_machine",count:1,components:{"test:meal":{id:"minecraft:bread",count:1b},"minecraft:block_entity_data":{id:"view_tick:meal",Extra:5}}}"#,
    )
    .unwrap()
    .unwrap()
}

/// The Inventory the meal apply hook writes for `bread` in slot 6.
fn meal_inventory(bread: &Tag) -> Tag {
    let Tag::Compound(mut slot_six) = bread.clone() else {
        panic!("test:meal is a compound");
    };
    slot_six.insert("Slot".into(), Tag::Byte(6));
    Tag::compound([
        ("Size", Tag::Int(9)),
        ("Items", Tag::List(vec![Tag::Compound(slot_six)])),
    ])
}

fn data_get_block(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> String {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, "data get block 1 64 1");
    let messages = game.server.chat_capture.take().unwrap_or_default();
    assert!(ok, "data get block failed");
    messages
        .first()
        .map(sunrise_game_data::text::Text::plain)
        .expect("data get block answers")
}

#[test]
#[ignore = "daily"]
fn implicit_components_place_reload_pick_and_copy() {
    use std::borrow::Cow;
    use sunrise_gameplay_common::game::block_items::{self, BlockItemsGameExt1};
    use sunrise_sim::{block_entity_item, save};

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::implicit_components_place_reload_pick_and_copy";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_IMPLICIT_COMPONENTS", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        assert_eq!(
            mod_api::__private::block_entity_implicit_components(IMPLICIT).to_vec(),
            vec![
                ("Energy".to_owned(), "test:energy".to_owned()),
                ("CustomName".to_owned(), "minecraft:custom_name".to_owned()),
            ]
        );
        game.with_turn(|game, lp| {
            let stack = sunrise_items::item_data::parse_stack(
                r#"{id:"minecraft:furnace",count:1,components:{"test:energy":500,"minecraft:custom_name":{text:"Named",color:"gold"},"minecraft:custom_data":{extra:7}}}"#,
            )
            .unwrap()
            .unwrap();
            let carried = block_items::components(&stack);
            assert_eq!(carried.get_str("test:energy"), Some(&Tag::Int(500)));
            let name = carried.get_str("minecraft:custom_name").cloned().unwrap();
            let extra = carried.get_str("minecraft:custom_data").cloned().unwrap();

            // Placement: the block entity placed from the stack, through the production path.
            place_subject(game, lp, IMPLICIT);
            game.apply_placed_item(lp, [POS.0, POS.1, POS.2], &stack, false);
            let key: Pos = POS;
            let saved = game.saved_block_entity(lp, key, false).expect("placed entity");
            assert_eq!(saved.get("Energy"), Some(&Tag::Int(500)));
            assert_eq!(saved.get("CustomName"), Some(&name));
            let Some(Tag::Compound(components)) = saved.get("components") else {
                panic!("the placed entity keeps its extra component");
            };
            assert_eq!(components.len(), 1);
            assert_eq!(components.get_str("minecraft:custom_data"), Some(&extra));

            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let subject = game.block_entity(lp, level, AT).unwrap();
            let expect_data = |game: &sunrise_gameplay::game::ServerGame<'_>,
                               lp: &sunrise_gameplay::game::server_side::ServerTurn,
                               subject: BlockEntityRef| {
                let data = subject
                    .data(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp })
                    .unwrap();
                assert_eq!(data.get_str("Energy"), Some(&Tag::Int(500)));
                assert_eq!(data.get_str("CustomName"), Some(&name));
            };
            expect_data(game, lp, subject);

            // Chunk save and reload keeps the implicit NBT and the extra component.
            let save_reload = |game: &sunrise_gameplay::game::ServerGame<'_>,
                               lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                let snapshots =
                    game.with_entities(lp, [lp.common.lv.world.chunks.get(&CHUNK).unwrap()]);
                let registry = game.pack.assets.registry;
                let biomes = game.res.biomes();
                let encoded = save::encode(&snapshots[0], registry, biomes, game.res.items());
                save::decode(&encoded, registry, biomes).unwrap()
            };
            let mut loaded = save_reload(game, lp);
            let BlockEntity::Mod(entity) = &loaded.block_entities[0].1 else {
                panic!("expected a mod block entity");
            };
            assert_eq!(entity.nbt.get_str("Energy"), Some(&Tag::Int(500)));
            assert_eq!(entity.nbt.get_str("CustomName"), Some(&name));
            assert!(
                loaded
                    .block_names
                    .iter()
                    .any(|(pos, tag)| *pos == POS && *tag == name),
                "the chunk keeps the styled custom name"
            );
            lp.common.lv.world.install_chunk_block_entities(&mut loaded);
            lp.common.lv.world.chunks.insert(CHUNK, Arc::new(loaded));
            lp.common.lv.world.modified.clear();
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let subject = game.block_entity(lp, level, AT).unwrap();
            game.fire_pending_block_entity_loads(lp);
            expect_data(game, lp, subject);
            let reloaded = save_reload(game, lp);
            let BlockEntity::Mod(entity) = &reloaded.block_entities[0].1 else {
                panic!("expected a mod block entity");
            };
            assert_eq!(entity.nbt.get_str("Energy"), Some(&Tag::Int(500)));

            // Pick with data: the implicit NBT and the extra come back as stack components.
            let picked = game.picked_stack(lp, [POS.0, POS.1, POS.2], true).expect("picked");
            let picked = block_items::components(&picked);
            assert_eq!(picked.get_str("test:energy"), Some(&Tag::Int(500)));
            assert_eq!(picked.get_str("minecraft:custom_name"), Some(&name));
            assert_eq!(picked.get_str("minecraft:custom_data"), Some(&extra));

            // Loot copy_components over the production collected components.
            let saved = game.saved_block_entity(lp, key, false).expect("reloaded entity");
            assert_eq!(saved.get("components"), Some(&Tag::Compound(components.clone())));
            let collected = block_entity_item::collected_components(&saved);
            assert_eq!(collected.get_str("test:energy"), Some(&Tag::Int(500)));
            assert_eq!(collected.get_str("minecraft:custom_name"), Some(&name));
            assert_eq!(collected.get_str("minecraft:custom_data"), Some(&extra));
            let copy = |function: &str| {
                let function = serde_json::from_str::<serde_json::Value>(function).unwrap();
                let mut copied = Vec::new();
                sunrise_world::loot::copy::copy_components(
                    &function,
                    |source| (source == "block_entity").then(|| Cow::Borrowed(&collected)),
                    |id, value| copied.push((id, value.clone())),
                );
                copied.sort_by(|a, b| a.0.cmp(&b.0));
                copied
            };
            assert_eq!(
                copy(r#"{"source":"block_entity","include":["test:energy","minecraft:custom_name"]}"#),
                vec![
                    ("minecraft:custom_name".to_owned(), name.clone()),
                    ("test:energy".to_owned(), Tag::Int(500)),
                ]
            );
            assert_eq!(copy(r#"{"source":"block_entity"}"#).len(), 3);

            use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
            game.build_registries();
            game.set_allow_commands(true);
            game.hold_console_body(
                lp,
                Box::new(PlayerMotion::new(game.motion, Vec3::new(3.5, 64.0, 1.5))),
            );
            game.update_chunk_tickets(lp);
            assert!(data_get_block(game, lp).contains("gold"), "/data get keeps the styled name");
        });
    });
}

#[test]
#[ignore = "daily"]
fn implicit_components_meal_inventory_round_trip() {
    use std::borrow::Cow;
    use sunrise_gameplay::game::server_side::advancements::View;
    use sunrise_gameplay_common::game::Hit;
    use sunrise_gameplay_common::game::block_items::{self, BlockItemsGameExt1};
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
    use sunrise_sim::save;

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::implicit_components_meal_inventory_round_trip";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_IMPLICIT_MEAL", &["run"]) {
        return;
    }
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common
                .lv
                .world
                .chunks
                .insert(CHUNK, Arc::new(Chunk::empty(0, 0)));
            let stone = game.pack.assets.registry.default_state("minecraft:stone").unwrap();
            lp.common.lv.world.set(POS.0, POS.1 - 1, POS.2, stone).unwrap();
            game.hold_console_body(
                lp,
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(3.5, 64.0, 1.5),
                )),
            );
            game.update_chunk_tickets(lp);

            let stack = meal_stack();
            let bread = block_items::components(&stack)
                .get_str("test:meal")
                .cloned()
                .unwrap();
            let inventory = meal_inventory(&bread);

            // The player's own placement: `BlockItem.place` onto the stone's top face.
            let place = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                         lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                         stack: ItemStack| {
                let hit = Hit {
                    pos: [POS.0, POS.1 - 1, POS.2],
                    inside: false,
                    face: [0, 1, 0],
                    point: [1.5, f64::from(POS.1), 1.5],
                };
                let selected = lp.common.pl.selected;
                lp.common.pl.inventory[selected] = Some(stack);
                game.server.forced_hit = Some(hit);
                assert!(game.use_hand(lp, Some(&hit)).unwrap());
                game.server.forced_hit = None;
                lp.common.pl.inventory[selected] = None;
            };
            let expect_data = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                               lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                let said = data_get_block(game, lp);
                assert!(said.contains("components: {}"), "{said}");
                assert!(!said.contains("test:meal"), "{said}");
                let saved = game.saved_block_entity(lp, POS, false).expect("meal entity");
                assert_eq!(saved.get("Inventory"), Some(&inventory));
                assert_eq!(saved.get("Extra"), Some(&Tag::Int(5)));
                assert!(saved.get("test:meal").is_none());
            };
            let expect_predicate = |game: &sunrise_gameplay::game::ServerGame<'_>,
                                    lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                let matches = |count: u8| {
                    let predicate = serde_json::json!({"block": {
                        "blocks": MEAL_MACHINE,
                        "nbt": r#"{Inventory:{Size:9,Items:[{Slot:6b,id:"minecraft:bread",count:1b}]}}"#,
                        "components": {"test:meal": {"id": "minecraft:bread", "count": count}},
                    }});
                    sunrise_sim::advancements::location(&predicate, [1.5, 64.5, 1.5], &View(game, lp))
                };
                assert!(matches(1));
                assert!(!matches(2));
            };

            place(game, lp, stack);
            assert_eq!(effects.meal_applies.load(Ordering::Relaxed), 1);
            let placed = effects
                .meal_placed
                .lock()
                .unwrap()
                .take()
                .expect("set_placed_by saw the block entity");
            assert_eq!(placed.get_str("Inventory"), Some(&inventory));
            assert_eq!(placed.get_str("Extra"), Some(&Tag::Int(5)));
            expect_data(game, lp);
            expect_predicate(game, lp);

            // Chunk save and reload keeps the slot without running the apply hook again.
            let snapshots =
                game.with_entities(lp, [lp.common.lv.world.chunks.get(&CHUNK).unwrap()]);
            let registry = game.pack.assets.registry;
            let biomes = game.res.biomes();
            let encoded = save::encode(&snapshots[0], registry, biomes, game.res.items());
            let mut loaded = save::decode(&encoded, registry, biomes).unwrap();
            lp.common.lv.world.block_entities.remove(&POS);
            lp.common.lv.world.install_chunk_block_entities(&mut loaded);
            lp.common.lv.world.chunks.insert(CHUNK, Arc::new(loaded));
            lp.common.lv.world.modified.clear();
            game.fire_pending_block_entity_loads(lp);
            expect_data(game, lp);
            expect_predicate(game, lp);
            assert_eq!(effects.meal_applies.load(Ordering::Relaxed), 1);

            // Ctrl + pick: the meal is a component and Inventory is stripped from the data.
            let picked = game.picked_stack(lp, AT, true).expect("picked");
            let components = block_items::components(&picked);
            assert_eq!(components.get_str("test:meal"), Some(&bread));
            let Some(Tag::Compound(data)) = components.get_str("minecraft:block_entity_data")
            else {
                panic!("the pick keeps the rest of the data");
            };
            assert!(data.get_str("Inventory").is_none());
            assert_eq!(data.get_str("Extra"), Some(&Tag::Int(5)));

            // A real break, then `copy_components` over what the removed block left behind.
            let selected = lp.common.pl.selected;
            lp.common.pl.inventory[selected] =
                Some(ItemStack::new("minecraft:iron_pickaxe", 1));
            let saved = game.saved_block_entity(lp, POS, false).unwrap();
            let state = lp.common.lv.world.block(POS.0, POS.1, POS.2);
            assert!(game.break_block_as_player(lp, AT, None).unwrap());
            assert!(!lp.common.lv.world.block_entities.contains_key(&POS));
            let source = sunrise_gameplay_common::game::spill_common::source_snapshot(
                saved, None, None, state,
            );
            let function =
                serde_json::json!({"source": "block_entity", "include": ["test:meal"]});
            let mut copied = Vec::new();
            sunrise_world::loot::copy::copy_components(
                &function,
                |name| (name == "block_entity").then(|| Cow::Borrowed(&source.components)),
                |id, value| copied.push((id, value.clone())),
            );
            assert_eq!(copied, vec![("test:meal".to_owned(), bread.clone())]);

            // Placing the picked stack puts the meal back into slot 6.
            place(game, lp, picked);
            assert_eq!(effects.meal_applies.load(Ordering::Relaxed), 2);
            expect_data(game, lp);
        });
    });
}

/// Panicking meal hooks: collect still reads Inventory, and a collect panic keeps it on pick.
#[test]
#[ignore = "daily"]
fn implicit_components_panic_isolation() {
    use sunrise_gameplay_common::game::block_items::{self, BlockItemsGameExt1};

    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::implicit_components_panic_isolation";
    const FLAG: &str = "SUNRISE_RESIDENT_VIEW_IMPLICIT_PANIC";
    if run_fresh_cases(NAME, FLAG, &["apply", "collect"]) {
        return;
    }
    let case = std::env::var(FLAG).unwrap();
    with_ticker(|game, effects| {
        game.with_turn(|game, lp| {
            place_subject(game, lp, MEAL);
            let stack = meal_stack();
            let bread = block_items::components(&stack)
                .get_str("test:meal")
                .cloned()
                .unwrap();
            let inventory = meal_inventory(&bread);
            let block_data =
                |components: &Compound| match components.get_str("minecraft:block_entity_data") {
                    Some(Tag::Compound(data)) => data.clone(),
                    _ => panic!("the pick keeps the rest of the data"),
                };

            // A normal placement: apply writes the Inventory the later steps read.
            game.apply_placed_item(lp, AT, &stack, false);
            assert_eq!(effects.meal_applies.load(Ordering::Relaxed), 1);

            match case.as_str() {
                "apply" => {
                    effects.meal_apply_panics.store(true, Ordering::Relaxed);
                    // Do not carry the meal on the failing call. Only collect can restore it.
                    let empty = ItemStack::new(MEAL_MACHINE, 1);
                    game.apply_placed_item(lp, AT, &empty, false);
                    assert_eq!(effects.meal_applies.load(Ordering::Relaxed), 2);

                    let picked = game.picked_stack(lp, AT, true).expect("picked");
                    assert!(effects.meal_collects.load(Ordering::Relaxed) > 0);
                    let components = block_items::components(&picked);
                    assert_eq!(components.get_str("test:meal"), Some(&bread));
                    let data = block_data(&components);
                    assert!(data.get_str("Inventory").is_none());
                    assert_eq!(data.get_str("Extra"), Some(&Tag::Int(5)));
                }
                "collect" => {
                    effects.meal_collect_panics.store(true, Ordering::Relaxed);
                    let picked = game.picked_stack(lp, AT, true).expect("picked");
                    let collected = effects.meal_collects.load(Ordering::Relaxed);
                    assert!(collected > 0, "the collect hook ran");
                    let components = block_items::components(&picked);
                    assert!(
                        components.get_str("test:meal").is_none(),
                        "the partial output is discarded"
                    );
                    let data = block_data(&components);
                    assert_eq!(data.get_str("Inventory"), Some(&inventory));
                    assert_eq!(data.get_str("Extra"), Some(&Tag::Int(5)));

                    // The poisoned collect is not called again.
                    let picked = game.picked_stack(lp, AT, true).expect("picked");
                    let components = block_items::components(&picked);
                    assert!(components.get_str("test:meal").is_none());
                    assert_eq!(
                        block_data(&components).get_str("Inventory"),
                        Some(&inventory)
                    );
                    assert_eq!(effects.meal_collects.load(Ordering::Relaxed), collected);
                }
                other => panic!("unknown case {other}"),
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn set_nbt_items_follows_declared_slot_count_and_clears_decoded_slots() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::set_nbt_items_follows_declared_slot_count_and_clears_decoded_slots";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_VIEW_ITEMS_NBT", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let machine_state = lp.common.lv.world.block(POS.0, POS.1, POS.2);

            // When the block declares item slots (slot_count > 0), "Items" is engine-owned.
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    machine_state.0,
                    Arc::new(ModContainer {
                        slots: 1,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(!view.set_nbt("Items".into(), Some(Tag::Int(1))));
                        assert!(view.nbt().get_str("Items").is_none());
                    })
                    .unwrap();
            }

            // Without declared item slots (slot_count == 0), "Items" is ordinary NBT.
            // Seed disk-decoded `entity.items` to verify equality no-op and stale-slot clearing.
            lp.common
                .lv
                .world
                .block_entities
                .set_mod_containers(Default::default());
            let decoded = sunrise_items::items::ItemStack::new("minecraft:stone", 3);
            if let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&POS)
            {
                entity.items = vec![Some(decoded)];
            } else {
                panic!("mod entity missing");
            }
            let expected_decoded = Tag::List(vec![Tag::compound([
                ("Slot", Tag::Byte(0)),
                ("id", Tag::String("minecraft:stone".into())),
                ("count", Tag::Int(3)),
            ])]);

            // Writing the equal encoded value is a no-op and does not journal.
            let result: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(!view.set_nbt("Items".into(), Some(expected_decoded.clone())));
                    })
                    .unwrap();
                assert_eq!(game.journal_kept(), (0, 0));
                Ok(())
            });
            assert_eq!(result, Ok(()));

            // Mutating "Items" clears stale decoded `entity.items` and stores the new NBT.
            let replacement = Tag::List(vec![Tag::compound([(
                "custom",
                Tag::String("payload".into()),
            )])]);
            {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(view.set_nbt("Items".into(), Some(replacement.clone())));
                        assert_eq!(view.nbt().get_str("Items"), Some(&replacement));
                        assert!(!view.set_nbt("Items".into(), Some(replacement.clone())));
                    })
                    .unwrap();
            }
            let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get(&POS) else {
                panic!("mod entity missing");
            };
            assert!(
                entity.items.is_empty(),
                "stale decoded item slots must be cleared when slotless Items NBT changes"
            );
            let saved = sunrise_sim::save::block_entity_encode::encode(
                POS,
                lp.common.lv.world.block_entities.get(&POS).unwrap(),
                MACHINE,
                game.res.items(),
            );
            assert_eq!(saved.get("Items"), Some(&replacement));

            // Clearing "Items" removes it from both NBT and encoded output.
            {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(view.set_nbt("Items".into(), None));
                        assert!(view.nbt().get_str("Items").is_none());
                        assert!(!view.set_nbt("Items".into(), None));
                    })
                    .unwrap();
            }
            let saved = sunrise_sim::save::block_entity_encode::encode(
                POS,
                lp.common.lv.world.block_entities.get(&POS).unwrap(),
                MACHINE,
                game.res.items(),
            );
            assert_eq!(saved.get("Items"), None);

            // Save/reload round-trip: canonical item-shaped "Items" stays verbatim in `nbt`
            // for slotless holders and is readable via `with_view`, while container-backed
            // holders still decode canonical entries into `entity.items`.
            {
                let mut access = access(game, lp, subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert!(view.set_nbt("Items".into(), Some(expected_decoded.clone())));
                        assert_eq!(view.nbt().get_str("Items"), Some(&expected_decoded));
                    })
                    .unwrap();
            }
            let saved_canonical = sunrise_sim::save::block_entity_encode::encode(
                POS,
                lp.common.lv.world.block_entities.get(&POS).unwrap(),
                MACHINE,
                game.res.items(),
            );
            assert_eq!(saved_canonical.get("Items"), Some(&expected_decoded));

            let (reloaded_pos, reloaded) =
                sunrise_sim::save::decode_block_entity_for_block(&saved_canonical, MACHINE)
                    .expect("slotless entity reloads");
            assert_eq!(reloaded_pos, POS);
            let BlockEntity::Mod(reloaded_mod) = &reloaded else {
                panic!("expected mod block entity");
            };
            assert!(
                reloaded_mod.items.is_empty(),
                "slotless load must keep canonical Items in nbt, not entity.items"
            );
            assert_eq!(reloaded_mod.nbt.get_str("Items"), Some(&expected_decoded));
            lp.common.lv.world.block_entities.insert(POS, reloaded);
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let reloaded_subject = game.block_entity(lp, level, [POS.0, POS.1, POS.2]).unwrap();
            {
                let mut access = access(game, lp, reloaded_subject);
                BlockEntityScope::new(&mut access)
                    .with_view(|mut view| {
                        assert_eq!(view.nbt().get_str("Items"), Some(&expected_decoded));
                        assert!(!view.set_nbt("Items".into(), Some(expected_decoded.clone())));
                    })
                    .unwrap();
            }

            let (_, container_reloaded) = sunrise_sim::save::decode_block_entity_for_block(
                &saved_canonical,
                CONTAINER_MACHINE,
            )
            .expect("container-backed entity reloads");
            let BlockEntity::Mod(container_mod) = &container_reloaded else {
                panic!("expected mod block entity");
            };
            assert_eq!(
                container_mod.items,
                vec![Some(sunrise_items::items::ItemStack::new(
                    "minecraft:stone",
                    3
                ))]
            );
            assert!(container_mod.nbt.get_str("Items").is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn blockless_scope_returns_none_for_view_and_keeps_host_and_transaction_working() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::blockless_scope_returns_none_for_view_and_keeps_host_and_transaction_working";
    if run_fresh_cases(NAME, "SUNRISE_BLOCKLESS_SCOPE", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let mut access = ResidentBlockEntityAccess::blockless(lp, game);
            let mut scope = BlockEntityScope::new(&mut access);
            assert_eq!(scope.with_view(|_| 1u32), None);
            let aborted: Result<(), mod_api::TransactionError<()>> =
                scope.transaction(|scope, _| {
                    assert_eq!(scope.with_view(|_| 1u32), None);
                    assert!(subject.set_data_slot(scope.host(), 0, 50).unwrap());
                    Err(())
                });
            assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
            assert_eq!(subject.data_slots(scope.host()).unwrap(), [23]);
            let committed: Result<(), mod_api::TransactionError<()>> =
                scope.transaction(|scope, _| {
                    assert!(subject.set_data_slot(scope.host(), 0, 55).unwrap());
                    Ok(())
                });
            assert_eq!(committed, Ok(()));
            assert_eq!(subject.data_slots(scope.host()).unwrap(), [55]);
            assert!(!access.items_changed());
        });
    });
}

#[test]
#[ignore = "daily"]
fn items_changed_tracks_committed_slot_writes_and_ignores_aborted_nested_transactions() {
    const NAME: &str = "cut_layout::game::server_side::native_hooks_server::block_entity_tick::tick_tests::items_changed_tracks_committed_slot_writes_and_ignores_aborted_nested_transactions";
    if run_fresh_cases(NAME, "SUNRISE_RESIDENT_ITEMS_CHANGED", &["run"]) {
        return;
    }
    with_ticker(|game, _| {
        game.with_turn(|game, lp| {
            let subject = place_subject(game, lp, KIND);
            let (handle, state) = game.resident_block_entity_target(lp, POS).unwrap();
            assert_eq!(handle, subject);
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    state.0,
                    Arc::new(sunrise_level::containers::ModContainer {
                        slots: 2,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            let stone = sunrise_items::items::ItemStack::new("minecraft:stone", 1)
                .try_into_api()
                .unwrap();
            let mut access = ResidentBlockEntityAccess::for_handle(lp, game, handle, state);
            {
                let mut scope = BlockEntityScope::new(&mut access);
                assert_eq!(
                    scope
                        .with_view(|mut view| view.set_item_slot(0, None))
                        .unwrap(),
                    Ok(false)
                );
            }
            assert!(!access.items_changed());

            {
                let mut scope = BlockEntityScope::new(&mut access);
                let aborted: Result<(), mod_api::TransactionError<()>> =
                    scope.transaction(|scope, _| {
                        assert_eq!(
                            scope
                                .with_view(|mut view| view.set_item_slot(0, Some(stone.clone())))
                                .unwrap(),
                            Ok(true)
                        );
                        Err(())
                    });
                assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
            }
            assert!(!access.items_changed());

            {
                let mut scope = BlockEntityScope::new(&mut access);
                let committed: Result<(), mod_api::TransactionError<()>> =
                    scope.transaction(|scope, _| {
                        assert_eq!(
                            scope
                                .with_view(|mut view| view.set_item_slot(0, Some(stone.clone())))
                                .unwrap(),
                            Ok(true)
                        );
                        Ok(())
                    });
                assert_eq!(committed, Ok(()));
                assert_eq!(
                    scope
                        .with_view(|view| view.item_slot(0).map(|s| s.count()))
                        .unwrap(),
                    Some(1)
                );
            }
            assert!(access.items_changed());
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_item_entity_refs::NativeItemEntityRefsGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
