//! Part state (#781) on real block entities: one value each, kept with its block entity
//! through ticks, transactions, replacement, saving and unloading.
use std::{
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};
use sunrise_gameplay_common::game::GameGameExt1;

use mod_api::{
    AttachmentDescriptor, AttachmentKey, BlockEntityPart, BlockEntityPartState, BlockEntityRef,
    BlockEntityTickEvent, BlockPart, Hooks, HostTransaction, PartStateError, Registrar, ServerHost,
    edit_part_state, read_state,
};
use sunrise_core::nbt::{Compound, Tag};
use sunrise_level::{
    chunk::Chunk,
    containers::{BlockEntity, ModBlockEntity},
};
use sunrise_mod_runtime::attachments::{
    AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
};

use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::world_biomes;

const PROGRESS_API_CODEC: mod_api::AttachmentCodec<i32> = mod_api::AttachmentCodec {
    encode: |n, _| {
        if *n == i32::MIN {
            return Err(AttachmentError::Encode);
        }
        Ok(Some([("n".into(), Tag::Int(*n))].into()))
    },
    decode: |saved: &Compound, _| match saved.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

const PROGRESS_CODEC: AttachmentCodec<i32> = AttachmentCodec {
    encode: |n, _| {
        if *n == i32::MIN {
            return Err(AttachmentError::Encode);
        }
        Ok(Some([("n".into(), Tag::Int(*n))].into()))
    },
    decode: |saved: &Compound, _| match saved.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

static PROGRESS: AttachmentType<i32> = AttachmentType {
    namespace: "part_state",
    name: "progress",
    default: || 0,
    codec: Some(PROGRESS_CODEC),
    copy_on_death: false,
    sync_codec: None,
};

/// Counts its block entity's ticks and records neighbor-change signals in its state.
#[derive(Clone)]
struct Press {
    progress: AttachmentKey<i32>,
    neighbor_log: Arc<Mutex<Vec<([i32; 3], i32, i32)>>>,
}
#[mod_api::sunrise_part]
impl BlockPart for Press {
    fn neighbor_changed(
        &self,
        level: &mut dyn mod_api::LevelWriteHost,
        event: &mut mod_api::NeighborChangedEvent,
    ) {
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        let Some(entity) = level.block_entity(pos) else {
            return;
        };
        let signal = level.best_neighbor_signal(pos).unwrap_or(0);
        self.edit_state_in(level, entity, |n| *n = signal).unwrap();
        let readback = self.state_in(level, entity, Clone::clone).unwrap();
        self.neighbor_log
            .lock()
            .unwrap()
            .push((pos, signal, readback));
    }
}
#[mod_api::sunrise_part]
impl BlockEntityPart for Press {
    fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
        let (level, pos, entity) = event
            .subject
            .with_view(|entity| (entity.level(), entity.position(), entity.handle()))
            .unwrap();
        let host = event.subject.host();
        assert_eq!(
            host.block_entity(level, pos),
            Some(entity),
            "resident during its tick"
        );
        self.edit_state(host, entity, |_, _tx, ticks| *ticks += 1)
            .unwrap();
    }
}
impl BlockEntityPartState for Press {
    type Data = i32;
    fn state_key(&self) -> &AttachmentKey<i32> {
        &self.progress
    }
}

#[derive(Clone)]
struct StateKeys {
    press: Press,
    /// Kept for the session only: no codec.
    scratch: AttachmentKey<i32>,
}

struct StateMod {
    keys: Arc<Mutex<Option<StateKeys>>>,
}
#[mod_api::__subscriptions]
impl Hooks for StateMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let progress = r
            .register_attachment_type(
                AttachmentDescriptor::new("part_state:progress", || 0_i32)
                    .serialize(PROGRESS_API_CODEC),
            )
            .unwrap();
        let scratch = r
            .register_attachment_type(AttachmentDescriptor::new("part_state:scratch", || 0_i32))
            .unwrap();
        let press = Press {
            progress,
            neighbor_log: Arc::new(Mutex::new(Vec::new())),
        };
        *self.keys.lock().unwrap() = Some(StateKeys {
            press: press.clone(),
            scratch,
        });
        let kind = r
            .block_entity_type("press")
            .blocks(&["part_state:press"])
            .build();
        r.block_entity_part_with_state(&kind, press).unwrap();
        let press = r.block_key("part_state:press");
        r.block_container(
            &press,
            mod_api::ModContainer {
                slots: 1,
                ..Default::default()
            },
        );
    }
    fn blocks(&self, _: &mod_api::RegistrationContext, e: &mut mod_api::BlocksEvent<'_>) {
        e.register(mod_api::Block::new("part_state:press", "minecraft:barrel").with_item(false))
            .unwrap();
    }
}

/// Run the test `name` with `StateMod` installed, in a fresh process: its content root
/// freezes the process's block entity types, which another test may already have frozen.
fn with_state_mod(
    name: &str,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &StateKeys),
) {
    if super::native_entity_refs::tests::run_fresh_cases(
        name,
        "SUNRISE_PART_STATE_GAME_CHILD",
        &["valid"],
    ) {
        return;
    }
    let keys = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "part_state",
        Box::new(StateMod { keys: keys.clone() }),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        super::native_entity_refs::tests::with_game_at(root.prepared().to_owned(), |game| {
            let state_keys = game.with_turn(|game, lp| {
                let state_keys = keys.lock().unwrap().clone().expect("StateMod registered");
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                state_keys
            });
            test(game, &state_keys);
        });
    });
}

/// A fresh press at `pos` in the level the game is in, and its handle.
fn press(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> BlockEntityRef {
    let block = game
        .pack
        .assets
        .registry
        .default_state("part_state:press")
        .unwrap();
    lp.common.lv.world.set(pos.0, pos.1, pos.2, block).unwrap();
    let entity = ModBlockEntity::new("part_state:press".into(), Default::default());
    lp.common
        .lv
        .world
        .block_entities
        .insert(pos, BlockEntity::Mod(Box::new(entity)));
    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
    game.block_entity(lp, level, [pos.0, pos.1, pos.2]).unwrap()
}

fn press_with_item_slot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> BlockEntityRef {
    // The save fixture never runs the block-entity tick that binds these declarations.
    let containers = game.native_containers();
    lp.common
        .lv
        .world
        .block_entities
        .set_mod_containers(containers);
    press(game, lp, pos)
}

fn stored(
    press: &Press,
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    entity: BlockEntityRef,
) -> Option<i32> {
    press
        .state_existing(
            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
            entity,
            |value| value.cloned(),
        )
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn part_state_is_per_block_entity_through_ticks_transactions_and_replacement() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::part_state_is_per_block_entity_through_ticks_transactions_and_replacement";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            use sunrise_gameplay_common::game::api_values::TryIntoApi;
            use sunrise_items::items::ItemStack;

            let (a, b) = (
                press_with_item_slot(game, lp, (1, 64, 1)),
                press(game, lp, (2, 64, 1)),
            );
            // Reads insert nothing.
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Ok(0)
            );
            assert_eq!(stored(press_part, game, lp, a), None);
            game.with_level(lp, |_, level, _| {
                assert_eq!(press_part.state_in(level, a, Clone::clone), Ok(0));
                assert_eq!(
                    press_part.state_existing_in(level, a, |value| value.cloned()),
                    Ok(None)
                );
            });
            assert_eq!(
                press_part.state_key().has(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::BlockEntity([1, 64, 1])
                ),
                Ok(false)
            );
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            assert_eq!(
                (
                    stored(press_part, game, lp, a),
                    stored(press_part, game, lp, b)
                ),
                (Some(7), None)
            );
            game.with_level(lp, |_, level, _| {
                assert_eq!(press_part.state_in(level, a, Clone::clone), Ok(7));
                assert_eq!(
                    press_part.state_existing_in(level, a, |value| value.cloned()),
                    Ok(Some(7))
                );
            });
            let mut chunk = lp.common.lv.world.chunks.remove(&(0, 0)).unwrap();
            game.with_level(lp, |_, level, _| {
                assert_eq!(
                    press_part.state_in(level, a, Clone::clone),
                    Err(PartStateError::Stale)
                );
                assert_eq!(
                    press_part.state_existing_in(level, a, |value| value.cloned()),
                    Err(PartStateError::Stale)
                );
            });
            game.install_live_features();
            let rain_pos = [4, 64, 4];
            let plains = world_biomes!(game).id("minecraft:plains");
            let column = Arc::make_mut(&mut chunk);
            let bottom = column.min_y() >> 2;
            // This column is open air with full skylight. Seed every quart cell that
            // BiomeManager.getBiome can select at rain_pos, independent of the zoom seed.
            for x in 0..=1 {
                for y in 15..=16 {
                    for z in 0..=1 {
                        column.set_biome_cell(x, y - bottom, z, plains);
                    }
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), chunk);
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            lp.common.lv.world.weather.rain_level = (1.0, 1.0);
            let server_rain = game
                .level_is_raining_at(lp, level, rain_pos)
                .expect("server weather read");
            assert!(server_rain, "the fixture position is exposed to rain");
            let dedicated = game.options.dedicated.take();
            let role = game.options.execution_role;
            game.options.execution_role =
                sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
            let client_view = sunrise_gameplay_common::game::native_level_signals::ReadLevel::new(
                &*lp,
                game,
                level,
                &lp.common.lv.world,
            );
            assert_eq!(press_part.state_in(&client_view, a, Clone::clone), Ok(0));
            assert_eq!(
                press_part.state_existing_in(&client_view, a, |value| value.cloned()),
                Ok(None)
            );
            assert_eq!(
                mod_api::LevelHost::is_raining_at(&client_view, rain_pos),
                server_rain,
                "a client Part reads weather from its bound world"
            );
            game.options.dedicated = dedicated;
            game.options.execution_role = role;

            // Its own tick reaches it while it is out of the world, under the same handle.
            game.tick_mod_block_entity(lp, (1, 64, 1));
            game.tick_mod_block_entity(lp, (1, 64, 1));
            assert_eq!(stored(press_part, game, lp, a), Some(9));
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    b,
                    Clone::clone
                ),
                Ok(0)
            );

            // An inner edit commits into the outer transaction, which then aborts: the value and
            // the chunk's unsaved mark go back, so a chunk that was clean is clean again.
            lp.common.lv.world.modified.clear();
            let aborted: Result<(), mod_api::TransactionError<()>> =
                (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        let stack = ItemStack::new("minecraft:stone", 1).try_into_api().unwrap();
                        assert_eq!(
                            press_part.edit_state(host, a, |host, tx, n| {
                                *n = 11;
                                a.set_item_slot(host, tx, 0, Some(stack))
                            }),
                            Ok(Ok(true)),
                        );
                        assert_eq!(
                            press_part.state(host, a, Clone::clone),
                            Ok(11),
                            "later steps see it"
                        );
                        assert!(
                            !sunrise_gameplay_common::game::transactions::save_gate_settled(),
                            "no save while it is tentative"
                        );
                        Err(())
                    });
            assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
            assert_eq!(stored(press_part, game, lp, a), Some(9));
            let Some(BlockEntity::Mod(restored)) =
                lp.common.lv.world.block_entities.get(&(1, 64, 1))
            else {
                panic!("the holder must survive the abort");
            };
            assert!(restored.items.iter().all(Option::is_none));
            assert!(
                !lp.common.lv.world.modified.contains(&(0, 0)),
                "clean after the abort"
            );

            // A panic inside an edit leaves no default behind.
            let host: &mut dyn ServerHost =
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
            let panicked = std::panic::catch_unwind(AssertUnwindSafe(|| {
                press_part.edit_state(host, b, |_, _tx, n| {
                    *n = 5;
                    panic!("edit fails");
                })
            }));
            assert!(panicked.is_err());
            assert!(game.transactions.is_empty());
            assert_eq!(stored(press_part, game, lp, b), None);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    b,
                    |_, _tx, n| *n = 8
                ),
                Ok(())
            );
            assert_eq!(stored(press_part, game, lp, b), Some(8));

            // The same state can't be edited from inside its own edit; another key can.
            let inner = press_part.edit_state(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                a,
                |host, _tx, n| {
                    *n = 10;
                    (
                        press_part.edit_state(host, a, |_, _tx, n| *n = 99),
                        edit_part_state(host, a, &keys.scratch, |_, _tx, n| *n = 1),
                    )
                },
            );
            assert_eq!(inner, Ok((Err(PartStateError::Reentrant), Ok(()))));
            assert_eq!(stored(press_part, game, lp, a), Some(10));
            assert_eq!(
                read_state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    &keys.scratch,
                    |value| value.cloned()
                ),
                Ok(Some(1))
            );

            // A value replaced while the closure ran refuses the edit and keeps the old one.
            let changed = press_part.edit_state(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                a,
                |host, _tx, n| {
                    *n = 12;
                    press_part
                        .state_key()
                        .set(host, Holder::BlockEntity([1, 64, 1]), 50)
                        .unwrap();
                },
            );
            assert_eq!(changed, Err(PartStateError::Changed));
            assert_eq!(stored(press_part, game, lp, a), Some(10));

            // Live edits do not invoke the persistence codec; an unencodable value is accepted
            // in memory, refused by `try_to_nbt`, and skipped without a last-good fallback at save.
            let edited = press_part.edit_state(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                a,
                |host, _tx, n| {
                    keys.scratch
                        .set(host, Holder::BlockEntity([1, 64, 1]), 8)
                        .unwrap();
                    *n = i32::MIN;
                },
            );
            assert_eq!(edited, Ok(()));
            assert_eq!(
                read_state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    &keys.scratch,
                    |value| value.copied()
                ),
                Ok(Some(8))
            );
            assert_eq!(stored(press_part, game, lp, a), Some(i32::MIN));
            let failed = lp
                .common
                .lv
                .world
                .block_entities
                .attachments((1, 64, 1))
                .unwrap()
                .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                .unwrap_err();
            assert_eq!(failed.namespace, "part_state");
            assert_eq!(failed.name, "progress");
            assert_eq!(failed.error, AttachmentError::Encode);
            let mut reported = Vec::new();
            let skipped = lp
                .common
                .lv
                .world
                .block_entities
                .attachments((1, 64, 1))
                .unwrap()
                .to_nbt_for_save(
                    sunrise_mod_runtime::attachments::CodecContext::empty(),
                    |_, ns, name, error| reported.push((ns.to_owned(), name.to_owned(), error)),
                );
            assert!(skipped.is_empty());
            assert_eq!(
                reported,
                vec![(
                    "part_state".to_owned(),
                    "progress".to_owned(),
                    AttachmentError::Encode
                )]
            );
            // Restore `a` and `scratch` to their prior values for the rest of the scenario.
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |host, _tx, n| {
                        keys.scratch
                            .set(host, Holder::BlockEntity([1, 64, 1]), 1)
                            .unwrap();
                        *n = 10;
                    }
                ),
                Ok(())
            );

            // An undecodable saved value refuses before the closure runs and keeps its bytes.
            let mut bad = Compound::new();
            bad.insert("n".into(), Tag::String("ten".into()));
            let mut saved = Attachments::default();
            PROGRESS.set(&mut saved, Holder::Level, 0).unwrap();
            let mut raw = saved
                .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                .unwrap();
            let Some(Tag::Compound(names)) = raw.get_str_mut("part_state") else {
                unreachable!()
            };
            let Some(Tag::Compound(entry)) = names.get_str_mut("progress") else {
                unreachable!()
            };
            entry.insert("value".into(), Tag::Compound(bad));
            lp.common
                .lv
                .world
                .block_entities
                .restore_attachments((2, 64, 1), Attachments::from_nbt(raw.clone()));
            let decode = PartStateError::Attachment {
                namespace: "part_state",
                name: "progress",
                error: AttachmentError::Decode,
            };
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    b,
                    Clone::clone
                ),
                Err(decode.clone())
            );
            let mut ran = false;
            lp.common.lv.world.modified.clear();
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    b,
                    |_, _tx, _| ran = true
                ),
                Err(decode)
            );
            assert!(!ran);
            assert!(
                !lp.common.lv.world.modified.contains(&(0, 0)),
                "a refused edit marks nothing"
            );
            assert_eq!(
                lp.common
                    .lv
                    .world
                    .block_entities
                    .attachments((2, 64, 1))
                    .unwrap()
                    .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                    .unwrap(),
                raw
            );

            // A block entity of the same place in another level has its own value, and a
            // handle answers only in its own level.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Ok(10)
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let nether = press(game, lp, (1, 64, 1));
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    nether,
                    Clone::clone
                ),
                Ok(0)
            );
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    nether,
                    |_, _tx, n| *n = 3
                ),
                Ok(())
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(stored(press_part, game, lp, a), Some(10));

            // A replacement at the same place is a new block entity with no value.
            lp.common.lv.world.block_entities.remove(&(1, 64, 1));
            let replacement = press(game, lp, (1, 64, 1));
            assert_ne!(replacement, a);
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 1
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(stored(press_part, game, lp, replacement), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_neighbour_changes_state_books_with_its_level_write() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_neighbour_changes_state_books_with_its_level_write";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            use sunrise_gameplay_common::game::api_values::TryIntoApi;

            let press_part = &keys.press;
            let entity = press(game, lp, (1, 64, 1));
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let redstone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:redstone_block")
                .unwrap();
            lp.common.lv.world.set(2, 64, 1, redstone).unwrap();
            lp.common.lv.world.modified.clear();
            assert!(!lp.common.lv.world.modified.contains(&(0, 0)));

            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [2, 64, 1],
                        redstone.try_into_api().unwrap(),
                        mod_api::NeighbourUpdate::Neighbours,
                    ),
                    Ok(true)
                );
                assert_eq!(
                    *press_part.neighbor_log.lock().unwrap(),
                    vec![([1, 64, 1], 15, 15)],
                    "real neighbor_changed writes the signal and reads it back via state_in"
                );
                assert_eq!(stored(press_part, game, lp, entity), Some(15));
                assert!(lp.common.lv.world.modified.contains(&(0, 0)));
                ((), false)
            });

            // Aborting the transaction rolls back both the attachment value and the chunk dirty mark.
            assert_eq!(stored(press_part, game, lp, entity), Some(7));
            assert!(
                !lp.common.lv.world.modified.contains(&(0, 0)),
                "aborting the neighbor_changed transaction must clear the chunk dirty mark"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_neighbour_changes_state_before_and_after_its_level_write_ends() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_neighbour_changes_state_before_and_after_its_level_write_ends";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            use sunrise_gameplay_common::game::api_values::TryIntoApi;

            let press_part = &keys.press;
            let key = (80, 80);
            let pos = (1283, 100, 1283);
            lp.lv.streaming.paused = false;
            assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
            lp.common
                .lv
                .world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            game.side_update_world(lp);

            let entity = press(game, lp, pos);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let redstone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:redstone_block")
                .unwrap();
            lp.common
                .lv
                .world
                .set(pos.0 + 1, pos.1, pos.2, redstone)
                .unwrap();
            lp.common.lv.world.modified.clear();
            assert!(!lp.common.lv.world.modified.contains(&key));

            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    level.update_neighbors(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [pos.0 + 1, pos.1, pos.2],
                        redstone.try_into_api().unwrap(),
                        mod_api::NeighbourUpdate::Neighbours,
                    ),
                    Ok(true)
                );
                assert_eq!(
                    *press_part.neighbor_log.lock().unwrap(),
                    vec![([pos.0, pos.1, pos.2], 15, 15)]
                );
                ((), true)
            });
            assert_eq!(stored(press_part, game, lp, entity), Some(15));
            assert!(lp.common.lv.world.modified.contains(&key));

            // Unload, save, and reload from disk to verify the committed state persists.
            assert!(lp.lv.streaming.set_forced(key.0, key.1, false));
            for _ in 0..9 {
                game.side_update_world(lp);
            }
            assert!(!lp.common.lv.world.chunks.contains_key(&key), "unloaded");
            game.save_level(lp, true).unwrap();
            let mut chunk = lp
                .lv
                .save
                .0
                .load(key.0, key.1, game.pack.assets.registry, world_biomes!(game))
                .unwrap();
            lp.common.lv.world.install_chunk_block_entities(&mut chunk);
            lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let reloaded = game.block_entity(lp, level, [pos.0, pos.1, pos.2]).unwrap();
            assert_ne!(reloaded, entity);
            assert_eq!(
                stored(press_part, game, lp, reloaded),
                Some(15),
                "the committed neighbor_changed edit saves and reloads"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_level_writer_validates_level_identity_and_loaned_block_entities() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_level_writer_validates_level_identity_and_loaned_block_entities";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            let entity = press(game, lp, (1, 64, 1));
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );

            // Loan the block entity out of the resident map; `edit_state_in` still accepts its live identity and journals the edit.
            let (lease, taken) = lp
                .common
                .lv
                .world
                .block_entities
                .take(&(1, 64, 1))
                .unwrap();
            game.storage_scope(lp, |game, lp, _| {
                game.with_level(lp, |_, level, ticks| {
                    let mut writer =
                        sunrise_gameplay_common::game::mod_api_host::LevelTicks::new(level, ticks);
                    assert_eq!(mod_api::LevelHost::block_entity(&writer, [1, 64, 1]), None);
                    assert_eq!(
                        press_part.edit_state_in(&mut writer, entity, |n| *n = 11),
                        Ok(())
                    );
                    assert_eq!(press_part.state_in(&writer, entity, Clone::clone), Ok(11));
                });
                ((), true)
            });
            assert!(lp.common.lv.world.block_entities.put(lease, taken));
            assert_eq!(stored(press_part, game, lp, entity), Some(11));

            // Reopen the world with a fresh epoch; handles from the prior open report `OtherLevel` on both occupied and empty cells.
            use mod_api::__private::game::Fields as _;
            use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;
            let stale_occupied = entity;
            let stale_empty = press(game, lp, (2, 64, 1));
            lp.common.lv.world.block_entities.remove(&(2, 64, 1));
            game.native_level_closed(lp, Dim::Overworld);
            game.native_lifecycle_world_closed(lp);
            game.native_lifecycle_open_started(lp);
            game.native_level_opened(lp, Dim::Overworld);
            let fresh = press(game, lp, (1, 64, 1));
            assert_ne!(stale_occupied.fields().level, fresh.fields().level);
            game.with_level(lp, |_, level, ticks| {
                let mut writer =
                    sunrise_gameplay_common::game::mod_api_host::LevelTicks::new(level, ticks);
                assert_eq!(
                    press_part.edit_state_in(&mut writer, stale_occupied, |n| *n = 99),
                    Err(PartStateError::OtherLevel)
                );
                assert_eq!(
                    press_part.edit_state_in(&mut writer, stale_empty, |n| *n = 99),
                    Err(PartStateError::OtherLevel)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn part_state_saves_with_its_chunk_and_reloads_under_a_fresh_handle() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::part_state_saves_with_its_chunk_and_reloads_under_a_fresh_handle";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            // A column far from the player, kept by a forced ticket while it is edited.
            let key = (80, 80);
            let pos = (1283, 100, 1283);
            // The test game starts with streaming paused, which never unloads.
            lp.lv.streaming.paused = false;
            assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
            lp.common
                .lv
                .world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            game.side_update_world(lp);
            let entity = press(game, lp, pos);
            lp.common.lv.world.modified.clear();
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            assert!(
                lp.common.lv.world.modified.contains(&key),
                "an edit marks its chunk for the unload's save"
            );
            assert_eq!(
                edit_part_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    &keys.scratch,
                    |_, _tx, n| *n = 4
                ),
                Ok(())
            );

            // The ticket goes and the residency owner (`update_world`) unloads the column: it
            // saves it, then drops its block entities and their live bindings. Its sweep runs every
            // eighth update.
            assert!(lp.lv.streaming.set_forced(key.0, key.1, false));
            for _ in 0..9 {
                game.side_update_world(lp);
            }
            assert!(!lp.common.lv.world.chunks.contains_key(&key), "unloaded");
            assert!(lp.common.lv.world.block_entities.attachments(pos).is_none());
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    entity,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );

            // Loaded back from the region file it was saved to, as streaming installs a column.
            game.save_level(lp, true).unwrap();
            let mut chunk = lp
                .lv
                .save
                .0
                .load(key.0, key.1, game.pack.assets.registry, world_biomes!(game))
                .unwrap();
            lp.common.lv.world.install_chunk_block_entities(&mut chunk);
            lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let reloaded = game.block_entity(lp, level, [pos.0, pos.1, pos.2]).unwrap();
            assert_ne!(reloaded, entity);
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    entity,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(stored(press_part, game, lp, reloaded), Some(7));
            assert_eq!(
                read_state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    reloaded,
                    &keys.scratch,
                    |value| value.cloned()
                ),
                Ok(None),
                "session only"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn item_slot_writes_save_but_menu_data_is_transient() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::item_slot_writes_save_but_menu_data_is_transient";
    with_state_mod(NAME, |game, _| {
        game.with_turn(|game, lp| {
            use sunrise_gameplay_common::game::api_values::TryIntoApi;
            use sunrise_items::items::ItemStack;

            let entity = press_with_item_slot(game, lp, (1, 64, 1));
            game.save_level(lp, true).unwrap();
            assert!(lp.common.lv.world.modified.is_empty());

            assert_eq!(
                entity.set_data_slots(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    vec![23]
                ),
                Ok(true)
            );
            assert_eq!(
                entity.set_data_slot(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    0,
                    42
                ),
                Ok(true)
            );
            assert_eq!(
                entity.data_slots(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(vec![42])
            );
            assert!(
                !lp.common.lv.world.modified.contains(&(0, 0)),
                "transient menu data edits must not mark the chunk unsaved"
            );
            game.save_level(lp, true).unwrap();
            assert!(lp.common.lv.world.modified.is_empty());

            // Both growing a lazy slot list and editing an existing slot must save
            // without an explicit notification, a ticker, or another dirty write.
            for count in [1, 2] {
                let item = ItemStack::new("minecraft:stone", count);
                let stack = item.clone().try_into_api().unwrap();
                assert_eq!(
                    game.storage_transaction(lp, |host, lp, tx| entity.set_item_slot(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                        tx,
                        0,
                        Some(stack)
                    )),
                    Ok(true)
                );
                game.save_level(lp, true).unwrap();
                let chunk = lp
                    .lv
                    .save
                    .0
                    .load(0, 0, game.pack.assets.registry, world_biomes!(game))
                    .unwrap();
                let [((1, 64, 1), BlockEntity::Mod(reloaded))] = chunk.block_entities.as_slice()
                else {
                    panic!("mod holder missing from saved chunk")
                };
                assert_eq!(reloaded.items, [Some(item)]);
                assert!(
                    reloaded.data.is_empty(),
                    "menu data resets even on a real save"
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn an_item_write_commits_in_its_own_level_despite_an_unrelated_transaction() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::an_item_write_commits_in_its_own_level_despite_an_unrelated_transaction";
    with_state_mod(NAME, |game, _| {
        game.with_turn(|game, lp| {
            let chunk = (0, 0);
            let pos = (1, 64, 1);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert(chunk, Arc::new(Chunk::empty(chunk.0, chunk.1)));
            let entity = press_with_item_slot(game, lp, pos);
            game.save_level(lp, true).unwrap();
            assert!(!lp.common.lv.world.modified.contains(&chunk));
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert!(!lp.common.lv.world.modified.contains(&chunk));

            game.storage_scope(lp, |game, lp, _| {
                // Like `execute in`: the Nether has no open journal to join.
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let stone = mod_api::ItemStack::new(
                    mod_api::__private::item_key("minecraft:stone").unwrap(),
                    1,
                )
                .unwrap();
                assert_eq!(
                    game.storage_transaction(lp, |host, lp, tx| entity.set_item_slot(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                        tx,
                        0,
                        Some(stone.clone())
                    )),
                    Ok(true)
                );
                assert!(
                    !lp.common.lv.world.modified.contains(&chunk),
                    "nested commit waits for the outer transaction"
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                ((), false)
            });
            assert!(game.transactions.is_empty());
            assert!(!lp.common.lv.world.modified.contains(&chunk));
            assert!(
                !game
                    .server
                    .levels
                    .0
                    .home(Dim::Nether)
                    .map(|l| &l.common.world)
                    .unwrap()
                    .modified
                    .contains(&chunk)
            );

            game.storage_scope(lp, |game, lp, _| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                let stone = mod_api::ItemStack::new(
                    mod_api::__private::item_key("minecraft:stone").unwrap(),
                    1,
                )
                .unwrap();
                assert_eq!(
                    game.storage_transaction(lp, |host, lp, tx| entity.set_item_slot(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                        tx,
                        0,
                        Some(stone)
                    )),
                    Ok(true)
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                ((), true)
            });
            assert!(game.transactions.is_empty());
            assert!(
                game.server
                    .levels
                    .0
                    .home(Dim::Nether)
                    .map(|l| &l.common.world)
                    .unwrap()
                    .modified
                    .contains(&chunk)
            );

            game.save_all_levels(lp, true).unwrap();
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let reloaded = lp
                .lv
                .save
                .0
                .load(
                    chunk.0,
                    chunk.1,
                    game.pack.assets.registry,
                    world_biomes!(game),
                )
                .unwrap();
            let [(_, BlockEntity::Mod(saved))] = reloaded.block_entities.as_slice() else {
                panic!("mod holder missing from saved Nether chunk")
            };
            assert_eq!(
                saved.items,
                [Some(sunrise_items::items::ItemStack::new(
                    "minecraft:stone",
                    1
                ))]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_parked_levels_part_state_edit_leaves_the_installed_levels_same_position_holder_alone() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_parked_levels_part_state_edit_leaves_the_installed_levels_same_position_holder_alone";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            let pos = (1, 64, 1);
            let overworld = press(game, lp, pos);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    overworld,
                    |_, _tx, n| *n = 10
                ),
                Ok(())
            );
            game.set_root_dim(lp, Dim::Nether).unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let nether = press(game, lp, pos);
            let nether_only = press(game, lp, (3, 64, 1));
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    nether,
                    |_, _tx, n| *n = 20
                ),
                Ok(())
            );
            lp.common.lv.world.modified.clear();
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            lp.common.lv.world.modified.clear();
            assert_eq!(stored(press_part, game, lp, nether), Some(20));

            // A commit lands in the handle's own level, not at the same place in the one in place.
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    nether,
                    |_, _tx, n| *n += 1
                ),
                Ok(())
            );
            assert_eq!(stored(press_part, game, lp, nether), Some(21));
            assert_eq!(stored(press_part, game, lp, overworld), Some(10));
            assert!(
                !lp.common.lv.world.modified.contains(&(0, 0)),
                "the level in place is not marked"
            );
            assert!(
                game.server
                    .levels
                    .0
                    .home(Dim::Nether)
                    .map(|l| &l.common.world)
                    .unwrap()
                    .modified
                    .contains(&(0, 0)),
                "the handle's level is"
            );

            // An abort puts the handle's level back and still leaves the level in place alone.
            let aborted: Result<(), mod_api::TransactionError<()>> =
                (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    as &mut dyn ServerHost)
                    .transaction(|host, _| {
                        assert_eq!(
                            press_part.edit_state(host, nether, |_, _tx, n| *n = 99),
                            Ok(())
                        );
                        assert_eq!(press_part.state(host, overworld, Clone::clone), Ok(10));
                        Err(())
                    });
            assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
            assert!(game.transactions.is_empty());
            assert_eq!(stored(press_part, game, lp, nether), Some(21));
            assert_eq!(stored(press_part, game, lp, overworld), Some(10));

            // A holder the level in place has nothing at is edited, not refused as stale.
            assert_eq!(stored(press_part, game, lp, nether_only), None);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    nether_only,
                    |_, _tx, n| *n = 5
                ),
                Ok(())
            );
            assert_eq!(stored(press_part, game, lp, nether_only), Some(5));
            assert!(
                lp.common
                    .lv
                    .world
                    .block_entities
                    .attachments((3, 64, 1))
                    .is_none(),
                "nothing appears in the level in place"
            );
        });
    });
}

/// What the attachment index answers for `entity`'s `progress`, without the handle check.
fn indexed(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    entity: BlockEntityRef,
    progress: &AttachmentKey<i32>,
) -> Option<i32> {
    use mod_api::AttachmentQueries;
    let host: &dyn mod_api::Host =
        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
    host.query(progress)
        .unwrap()
        .get(
            game.attachment_frame_borrow(),
            mod_api::AttachmentHolder::BlockEntity(entity),
            |value| value.cloned(),
        )
        .ok()
        .flatten()
}

#[test]
#[ignore = "daily"]
fn a_removal_retires_its_state_only_at_the_root_commit() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_removal_retires_its_state_only_at_the_root_commit";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            let progress = press_part.state_key();
            let pos = (1, 64, 1);
            let a = press(game, lp, pos);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    a,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );

            // Removed and replaced inside a transaction that then aborts: the handle is stale
            // while it is open, but the index keeps the map bound; the abort brings the very
            // binding back, and the tentative block entity's handle stays stale.
            let tentative = game.storage_scope(lp, |game, lp, _| {
                game.journal_remove_block_entity(lp, pos);
                assert_eq!(
                    press_part.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        },
                        a,
                        Clone::clone
                    ),
                    Err(PartStateError::Stale)
                );
                assert_eq!(
                    indexed(game, lp, a, progress),
                    Some(7),
                    "still bound until the root commits"
                );
                let tentative = press(game, lp, pos);
                assert_eq!(
                    press_part.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt {
                            g: &mut *game,
                            lp: &mut *lp
                        },
                        tentative,
                        |_, _tx, n| *n = 5
                    ),
                    Ok(())
                );
                (tentative, false)
            });
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Ok(7)
            );
            assert_eq!(indexed(game, lp, a, progress), Some(7));
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    tentative,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(indexed(game, lp, tentative, progress), None);

            // A nested removal committed into its parent is still not published.
            game.storage_scope(lp, |game, lp, _| {
                game.storage_scope(lp, |game, lp, _| {
                    game.journal_remove_block_entity(lp, pos);
                    ((), true)
                });
                assert_eq!(indexed(game, lp, a, progress), Some(7));
                // The root commit retires it.
                ((), true)
            });
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    a,
                    Clone::clone
                ),
                Err(PartStateError::Stale)
            );
            assert_eq!(indexed(game, lp, a, progress), None);
            assert!(lp.common.lv.world.block_entities.attachments(pos).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_save_or_unload_during_a_transaction_writes_only_committed_state() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::a_save_or_unload_during_a_transaction_writes_only_committed_state";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            let (key, pos) = ((80, 80), (1283, 100, 1283));
            lp.lv.streaming.paused = false;
            assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
            lp.common
                .lv
                .world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            game.side_update_world(lp);
            let entity = press(game, lp, pos);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    entity,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let reload =
                |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    let chunk = lp
                        .lv
                        .save
                        .0
                        .load(key.0, key.1, game.pack.assets.registry, world_biomes!(game))
                        .unwrap();
                    let saved = chunk.saved.as_ref().unwrap();
                    let (_, map) = saved
                        .block_entity_attachments
                        .iter()
                        .find(|(at, _)| *at == pos)
                        .unwrap();
                    PROGRESS.get_existing(&mut map.clone(), Holder::Level)
                };

            // A save asked for while an edit is tentative is refused; once it aborts, the save
            // writes the committed value.
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    press_part.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        entity,
                        |_, _tx, n| *n = 9
                    ),
                    Ok(())
                );
                assert!(
                    game.save_level(lp, true).is_err(),
                    "refused while tentative"
                );
                ((), false)
            });
            game.save_level(lp, true).unwrap();
            assert_eq!(reload(game, lp), Ok(Some(7)));

            // An unload due while a transaction is open waits for it to close, then saves the
            // committed value.
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(
                    press_part.edit_state(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        entity,
                        |_, _tx, n| *n = 11
                    ),
                    Ok(())
                );
                assert!(lp.lv.streaming.set_forced(key.0, key.1, false));
                for _ in 0..9 {
                    game.side_update_world(lp);
                }
                assert!(
                    lp.common.lv.world.chunks.contains_key(&key),
                    "kept while tentative"
                );
                assert_eq!(
                    press_part.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        entity,
                        Clone::clone
                    ),
                    Ok(11)
                );
                ((), false)
            });
            game.side_update_world(lp);
            assert!(!lp.common.lv.world.chunks.contains_key(&key), "unloaded");
            game.save_level(lp, true).unwrap();
            assert_eq!(reload(game, lp), Ok(Some(7)));
        });
    });
}

#[test]
#[ignore = "daily"]
fn one_position_replaced_twice_in_an_aborted_transaction_gets_its_original_back() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::one_position_replaced_twice_in_an_aborted_transaction_gets_its_original_back";
    with_state_mod(NAME, |game, keys| {
        game.with_turn(|game, lp| {
            let press_part = &keys.press;
            let progress = press_part.state_key();
            let pos = (1, 64, 1);
            let original = press(game, lp, pos);
            assert_eq!(
                press_part.edit_state(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    original,
                    |_, _tx, n| *n = 7
                ),
                Ok(())
            );
            let tentative = game.storage_scope(lp, |game, lp, _| {
                let mut tentative = Vec::new();
                for value in [20, 30] {
                    game.journal_remove_block_entity(lp, pos);
                    let replacement = press(game, lp, pos);
                    assert_eq!(
                        press_part.edit_state(
                            &mut sunrise_gameplay::game::server_side::ServerAt {
                                g: &mut *game,
                                lp: &mut *lp
                            },
                            replacement,
                            |_, _tx, n| *n = value
                        ),
                        Ok(())
                    );
                    tentative.push(replacement);
                }
                assert_eq!(
                    indexed(game, lp, original, progress),
                    Some(7),
                    "bound until the root commits"
                );
                (tentative, false)
            });
            assert_eq!(
                press_part.state(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    original,
                    Clone::clone
                ),
                Ok(7)
            );
            assert_eq!(indexed(game, lp, original, progress), Some(7));
            for handle in tentative {
                assert_eq!(
                    press_part.state(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        handle,
                        Clone::clone
                    ),
                    Err(PartStateError::Stale)
                );
                assert_eq!(indexed(game, lp, handle, progress), None);
            }
        })
    });
}

#[path = "block_entity_part_state_tests/fixture.rs"]
mod fixture;

struct NativeFixture;
#[mod_api::__subscriptions]
impl Hooks for NativeFixture {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        fixture::register(r);
    }
    fn blocks(&self, _: &mod_api::RegistrationContext, e: &mut mod_api::BlocksEvent<'_>) {
        fixture::blocks(e);
    }
}

/// The fixture's value at `pos`, read from its saved form.
fn saved_value(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    name: &str,
) -> Option<i32> {
    let saved = lp
        .common
        .lv
        .world
        .block_entities
        .attachments(pos)?
        .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
        .unwrap();
    let Some(Tag::Compound(names)) = saved.get_str("part_state_fixture") else {
        return None;
    };
    let Some(Tag::Compound(entry)) = names.get(&name.into()) else {
        return None;
    };
    match entry.get_str("value") {
        Some(Tag::Compound(value)) => match value.get_str("n") {
            Some(Tag::Int(n)) => Some(*n),
            _ => None,
        },
        _ => None,
    }
}

/// Ticks the fixture's block entity at `pos` once in `mode`, its only data slot (data slots are
/// not saved, so a reloaded one has none).
fn tick_in(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
    mode: i32,
) {
    let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&pos) else {
        panic!("no fixture block entity at {pos:?}")
    };
    entity.data = vec![mode];
    game.tick_mod_block_entity(lp, pos);
    assert!(game.transactions.is_empty());
}

/// The Part counts ticks across an aborted edit, a refused recursive edit and a chunk
/// unload/reload. An undecodable value refuses the edit without changing its saved bytes.
#[test]
#[ignore = "daily"]
fn part_state_counts_ticks_across_chunk_reload() {
    const NAME: &str = "cut_layout::game::server_side::block_entity_part_state_tests::part_state_counts_ticks_across_chunk_reload";
    if super::native_entity_refs::tests::run_fresh_cases(
        NAME,
        "SUNRISE_PART_STATE_CHILD",
        &["game"],
    ) {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::run_with_game_stack(|| {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "part_state_fixture",
            Box::new(NativeFixture),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
            mod_api::__private::mark_game_thread();
            let base =
                std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
            let root =
                sunrise_gameplay_common::game::mods::content_root(&base, &Default::default())
                    .unwrap();
            super::native_entity_refs::tests::with_game_at(root.prepared().to_owned(), |game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    let (key, pos) = ((80, 80), (1283, 100, 1283));
                    lp.lv.streaming.paused = false;
                    assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
                    game.side_update_world(lp);
                    let block = game
                        .pack
                        .assets
                        .registry
                        .default_state("part_state_fixture:part_state")
                        .unwrap();
                    lp.common.lv.world.set(pos.0, pos.1, pos.2, block).unwrap();
                    let entity = ModBlockEntity::new(
                        "part_state_fixture:part_state".into(),
                        sunrise_level::containers::ModBlockEntityFields {
                            data: vec![0],
                            ..Default::default()
                        },
                    );
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert(pos, BlockEntity::Mod(Box::new(entity)));
                    for _ in 0..3 {
                        tick_in(game, lp, pos, 0);
                    }
                    assert_eq!(saved_value(game, lp, pos, "part_state_count"), Some(3));

                    // Unloaded by the owner, then loaded back from the region file.
                    assert!(lp.lv.streaming.set_forced(key.0, key.1, false));
                    for _ in 0..9 {
                        game.side_update_world(lp);
                    }
                    assert!(!lp.common.lv.world.chunks.contains_key(&key), "unloaded");
                    assert!(lp.common.lv.world.block_entities.attachments(pos).is_none());
                    game.save_level(lp, true).unwrap();
                    let mut chunk = lp
                        .lv
                        .save
                        .0
                        .load(key.0, key.1, game.pack.assets.registry, world_biomes!(game))
                        .unwrap();
                    lp.common.lv.world.install_chunk_block_entities(&mut chunk);
                    lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
                    tick_in(game, lp, pos, 0);
                    assert_eq!(
                        saved_value(game, lp, pos, "part_state_count"),
                        Some(4),
                        "reloaded"
                    );

                    // An undecodable saved count: refused, bytes kept, and the Part continues.
                    let mut raw = lp
                        .common
                        .lv
                        .world
                        .block_entities
                        .attachments(pos)
                        .unwrap()
                        .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                        .unwrap();
                    let Some(Tag::Compound(names)) = raw.get_str_mut("part_state_fixture") else {
                        unreachable!()
                    };
                    let Some(Tag::Compound(count)) = names.get_str_mut("part_state_count") else {
                        unreachable!()
                    };
                    count.insert(
                        "value".into(),
                        Tag::Compound([("n".into(), Tag::String("five".into()))].into()),
                    );
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .restore_attachments(pos, Attachments::from_nbt(raw.clone()));
                    tick_in(game, lp, pos, 1);
                    let after = lp
                        .common
                        .lv
                        .world
                        .block_entities
                        .attachments(pos)
                        .unwrap()
                        .try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                        .unwrap();
                    let Some(Tag::Compound(names)) = after.get_str("part_state_fixture") else {
                        unreachable!()
                    };
                    let Some(Tag::Compound(before)) = raw.get_str("part_state_fixture") else {
                        unreachable!()
                    };
                    assert_eq!(
                        names.get_str("part_state_count"),
                        before.get_str("part_state_count"),
                        "its bytes are kept"
                    );
                    assert_eq!(saved_value(game, lp, pos, "part_state_mark"), Some(1));
                });
            });
        });
    });
}

use sunrise_gameplay_common::game::side_ops::events::EventsSideGameExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
