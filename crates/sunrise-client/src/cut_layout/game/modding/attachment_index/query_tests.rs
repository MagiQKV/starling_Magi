//! Observable host query semantics through real holder writes and transaction journals.
#[cfg(test)]
use super::*;
use mod_api::prelude::ModStateHost as _;
use mod_api::{AttachmentDescriptor, AttachmentKey, AttachmentQueries, AttachmentQueriesMut};
use std::sync::{Arc, Mutex};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::Dim;
use sunrise_level::chunk::Chunk;
use sunrise_mod_runtime::attachments::Holder;

struct QueryMod(Arc<Mutex<Option<AttachmentKey<u32>>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for QueryMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let key = r
            .register_attachment_type(AttachmentDescriptor::new("query_test:value", || 0u32))
            .unwrap();
        *self.0.lock().unwrap() = Some(key);
    }
}

fn with_query_game(
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &AttachmentKey<u32>),
) {
    let key_slot = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "query_test",
        Box::new(QueryMod(key_slot.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let key = key_slot
                .lock()
                .unwrap()
                .clone()
                .expect("QueryMod registered");
            test(game, &key);
        });
    });
}

fn values(host: &dyn mod_api::Host, key: &AttachmentKey<u32>) -> Vec<u32> {
    let scope = host.attachment_read_scope().unwrap();
    let query = host.query(key).unwrap();
    let mut rows = query.iter();
    std::iter::from_fn(|| rows.try_next().unwrap())
        .map(|row| row.with_value(scope, |value| *value).unwrap())
        .collect()
}

#[test]
#[ignore = "daily"]
fn inspecting_a_loaded_chunk_does_not_create_or_dirty_attachment_storage() {
    with_query_game(|game, key| {
        game.with_turn(|game, lp| {
            let pos = [2, 3];
            let holder = mod_api::Holder::Chunk(pos);
            let coord = (pos[0], pos[1]);
            let column = Arc::new(Chunk::with_layout(
                pos[0],
                pos[1],
                lp.common.lv.world.shape.column(),
            ));
            lp.common.lv.world.chunks.insert(coord, column.clone());
            lp.common.lv.world.modified.clear();
            lp.common.lv.world.attachment_syncs.clear();
            assert_eq!(
                key.has(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder
                ),
                Ok(false)
            );
            assert_eq!(
                key.get_existing(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    |value| value.copied()
                ),
                Ok(None)
            );
            let kept = lp.common.lv.world.chunks.get(&coord).unwrap();
            assert!(Arc::ptr_eq(kept, &column));
            assert!(kept.saved.is_none());
            assert!(!lp.common.lv.world.modified.contains(&coord));
            assert!(lp.common.lv.world.attachment_syncs.is_empty());
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                holder,
                37,
            )
            .unwrap();
            assert!(lp.common.lv.world.modified.contains(&coord));
            assert_eq!(
                key.get_existing(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    |value| value.copied()
                ),
                Ok(Some(37))
            );
            assert!(
                lp.common.lv.world.attachment_syncs.is_empty(),
                "the unsynced key has no packet"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn query_snapshot_dimension_and_stale_writes() {
    with_query_game(|game, key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            assert!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                )
                .is_empty()
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((2, 3), Arc::new(Chunk::empty(2, 3)));
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                Holder::Chunk([2, 3]),
                10,
            )
            .unwrap();
            let batch = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(key)
                .unwrap();
            let row = batch.iter().try_next().unwrap().unwrap();
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                Holder::Chunk([2, 3]),
                11,
            )
            .unwrap();
            assert_eq!(
                row.with_value(Default::default(), |value| *value).unwrap(),
                10
            );
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [11]
            );
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                )
                .is_empty()
            );
            assert_eq!(
                row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    12
                ),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((2, 3), Arc::new(Chunk::empty(2, 3)));
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                Holder::Chunk([2, 3]),
                20,
            )
            .unwrap();
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [20]
            );
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [11]
            );
            row.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                12,
            )
            .unwrap();
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [12]
            );
            let retained = lp.common.lv.world.chunks.remove(&(2, 3)).unwrap();
            assert!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                )
                .is_empty()
            );
            assert_eq!(
                row.with_value(game.attachment_frame_borrow(), |value| *value)
                    .unwrap(),
                10
            );
            assert_eq!(
                row.remove(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            lp.common.lv.world.chunks.insert((2, 3), retained);
            assert_eq!(
                row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    13
                ),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            let fresh = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(key)
                .unwrap();
            let fresh_row = fresh.iter().try_next().unwrap().unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert((2, 3), Arc::new(Chunk::empty(2, 3)));
            assert_eq!(
                fresh_row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    14
                ),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            assert!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                )
                .is_empty()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn query_writes_join_transaction_journal_without_implicit_commit() {
    with_query_game(|game, key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            lp.common
                .lv
                .world
                .chunks
                .insert((2, 3), Arc::new(Chunk::empty(2, 3)));
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                Holder::Chunk([2, 3]),
                10,
            )
            .unwrap();
            let batch = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(key)
                .unwrap();
            let row = batch.iter().try_next().unwrap().unwrap();
            let aborted: Result<(), ()> = game.storage_transaction(lp, |host, lp, _| {
                row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                    11,
                )
                .unwrap();
                assert_eq!(
                    values(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: host, lp: &*lp },
                        key
                    ),
                    [11]
                );
                let current = sunrise_gameplay::game::server_side::ServerAt { g: host, lp }
                    .query_mut(key)
                    .unwrap();
                current
                    .iter()
                    .try_next()
                    .unwrap()
                    .unwrap()
                    .remove(&mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp })
                    .unwrap();
                assert!(
                    values(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: host, lp: &*lp },
                        key
                    )
                    .is_empty()
                );
                Err(())
            });
            assert_eq!(aborted, Err(()));
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [10]
            );
            assert_eq!(
                row.with_value(game.attachment_frame_borrow(), |value| *value)
                    .unwrap(),
                10
            );
            let committed: Result<(), ()> = game.storage_transaction(lp, |host, lp, _| {
                let current = sunrise_gameplay::game::server_side::ServerAt { g: host, lp }
                    .query_mut(key)
                    .unwrap();
                current
                    .iter()
                    .try_next()
                    .unwrap()
                    .unwrap()
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                        15,
                    )
                    .unwrap();
                Ok(())
            });
            assert_eq!(committed, Ok(()));
            drop(batch);
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [15]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn rolled_back_attachment_queries_cannot_read_or_write_a_resident_holder() {
    use mod_api::AttachmentRowError::OutsideTransaction;

    with_query_game(|game, key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            lp.common
                .lv
                .world
                .chunks
                .insert((2, 3), Arc::new(Chunk::empty(2, 3)));
            let holder = Holder::Chunk([2, 3]);
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                holder,
                10,
            )
            .unwrap();
            let before = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(key)
                .unwrap();
            let before_row = before.iter().try_next().unwrap().unwrap();
            let scoped_holder = before_row.holder();

            let reader = std::cell::OnceCell::new();
            let writer = std::cell::OnceCell::new();
            let (mut retained_iter, read_row, write_row) = game.storage_scope(lp, |game, lp, _| {
                key.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    11,
                )
                .unwrap();
                let reader = reader.get_or_init(|| {
                    sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    }
                    .query(key)
                    .unwrap()
                });
                let writer = writer.get_or_init(|| {
                    sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        .query_mut(key)
                        .unwrap()
                });
                let mut retained_iter = reader.iter();
                let read_row = retained_iter.try_next().unwrap().unwrap();
                let write_row = writer.iter().try_next().unwrap().unwrap();
                assert_eq!(
                    read_row.with_value(Default::default(), |value| {
                        panic!("backend-less scope read ran: {value}")
                    }),
                    Err(OutsideTransaction)
                );
                let mut foreign =
                    sunrise_mod_runtime::attachments::AttachmentQueryScopes::default();
                foreign.enter();
                assert_eq!(
                    write_row.with_value(
                        mod_api::__private::game::attachment_read_scope(&foreign),
                        |value| { panic!("foreign scope read ran: {value}") },
                    ),
                    Err(OutsideTransaction)
                );
                let host = sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                let scope = host.attachment_read_scope().unwrap();
                assert_eq!(read_row.with_value(scope, |value| *value), Ok(11));
                assert_eq!(write_row.with_value(scope, |value| *value), Ok(11));
                assert_eq!(
                    reader.get(scope, scoped_holder, |value| value.cloned()),
                    Ok(Some(11))
                );
                assert_eq!(
                    reader.get(
                        mod_api::__private::game::attachment_read_scope(&foreign),
                        scoped_holder,
                        |_| panic!("foreign read scope ran a keyed projection"),
                    ),
                    Err(OutsideTransaction)
                );
                game.storage_scope(lp, |game, _, _| {
                    assert_eq!(
                        read_row.with_value(game.attachment_frame_borrow(), |value| *value),
                        Err(OutsideTransaction)
                    );
                    ((), false)
                });
                assert_eq!(
                    read_row.with_value(game.attachment_frame_borrow(), |value| *value),
                    Ok(11)
                );
                ((retained_iter, read_row, write_row), false)
            });
            let reader = reader.get().unwrap();
            let writer = writer.get().unwrap();

            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [10]
            );
            assert_eq!(
                reader.get(game.attachment_frame_borrow(), scoped_holder, |_| {
                    panic!("closed scope ran a keyed projection")
                }),
                Err(OutsideTransaction)
            );
            assert!(matches!(retained_iter.try_next(), Err(OutsideTransaction)));
            assert!(matches!(writer.iter().try_next(), Err(OutsideTransaction)));
            assert_eq!(
                read_row.with_value(game.attachment_frame_borrow(), |value| *value),
                Err(OutsideTransaction)
            );
            assert_eq!(
                write_row.with_value(game.attachment_frame_borrow(), |value| *value),
                Err(OutsideTransaction)
            );
            assert_eq!(
                write_row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    99
                ),
                Err(OutsideTransaction)
            );
            assert_eq!(
                write_row
                    .remove(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }),
                Err(OutsideTransaction)
            );
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [10]
            );
            before_row
                .set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    12,
                )
                .unwrap();
            assert_eq!(
                values(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                    key
                ),
                [12]
            );
        });
    });
}
