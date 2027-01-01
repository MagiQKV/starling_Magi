#[cfg(test)]
use super::*;
use mod_api::prelude::ModStateHost as _;
use mod_api::{AttachmentDescriptor, AttachmentKey, AttachmentQueries, AttachmentQueriesMut};
use std::sync::{Arc, Mutex};
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::Dim;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::store::key::EntityKey;

struct ManaMod(Arc<Mutex<Option<AttachmentKey<i32>>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ManaMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let key = r
            .register_attachment_type(AttachmentDescriptor::new("test:mana", || 0i32))
            .unwrap();
        *self.0.lock().unwrap() = Some(key);
    }
}

fn with_mana_game(
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &AttachmentKey<i32>),
) {
    let key_slot = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "test",
        Box::new(ManaMod(key_slot.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let key = key_slot
                .lock()
                .unwrap()
                .clone()
                .expect("ManaMod registered");
            test(game, &key);
        });
    });
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn mob(uuid: [i32; 4]) -> Tag {
    Tag::compound([
        ("id", Tag::String("minecraft:cow".into())),
        ("UUID", Tag::IntArray(uuid.to_vec())),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(1.0f64.to_bits()),
                Tag::Double(70.0f64.to_bits()),
                Tag::Double(3.0f64.to_bits()),
            ]),
        ),
        (
            sunrise_mod_runtime::attachments::ATTACHMENTS_KEY,
            Tag::compound([(
                "test",
                Tag::compound([(
                    "mana",
                    Tag::compound([("value", Tag::Compound(Default::default()))]),
                )]),
            )]),
        ),
    ])
}

#[test]
#[ignore = "daily"]
fn saved_mob_binding_survives_store_back_and_retires_at_sweep() {
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                &mut lp.common.lv.world,
                (0, 0),
            );
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let uuid = [17, 18, 19, 20];
            let id = game.load_mob(lp, mob(uuid), None).unwrap();
            let mob_key = entity_key(lp, id).unwrap();
            // Check residency before a typed read decodes the saved entry.
            let index = game.attachment_indexes[&Dim::Overworld].clone();
            let key = ("test".into(), "mana".into());
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            value_key
                .set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    7,
                )
                .unwrap();
            let old = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(value_key)
                .unwrap();
            let row = old.iter().try_next().unwrap().unwrap();
            let work = index.lock().unwrap().work_count();
            let replacement = *lp.common.lv.store.base(mob_key).unwrap();
            game.commit_base(lp, mob_key, &replacement);
            assert!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key)
                    .unwrap()
                    .attachment_lifetime
                    .is_bound()
            );
            let after = index.lock().unwrap().work_count();
            assert_eq!(after, work);
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            assert_eq!(
                value_key.get(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    Clone::clone
                ),
                Ok(7)
            );
            assert_eq!(
                sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    .query(value_key)
                    .unwrap()
                    .iter()
                    .try_next()
                    .unwrap()
                    .unwrap()
                    .with_value(game.attachment_frame_borrow(), |value| *value),
                Ok(7)
            );
            let entity = game.entity(lp, id).unwrap();
            assert!(game.entity_discard(lp, entity));
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            game.native_removals_flush(lp);
            lp.lv.chunk_ticking.tickets.update(None);
            game.tick_creature_entities(lp).unwrap();
            assert!(lp.common.lv.bodies.mobs.iter().len() == 0);
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
            assert_eq!(
                row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    9
                ),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            assert_eq!(
                row.with_value(game.attachment_frame_borrow(), |value| *value)
                    .unwrap(),
                7
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn saved_mob_binding_tracks_serialized_transfer_and_parked_levels() {
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let uuid = [21, 22, 23, 24];
            let id = game.load_mob(lp, mob(uuid), None).unwrap();
            let source = game.attachment_indexes[&Dim::Overworld].clone();
            let key = ("test".into(), "mana".into());
            assert_eq!(source.lock().unwrap().snapshot(&key).len(), 1);
            value_key
                .set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    11,
                )
                .unwrap();
            let batch = sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                .query_mut(value_key)
                .unwrap();
            let row = batch.iter().try_next().unwrap().unwrap();
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(source.lock().unwrap().snapshot(&key).len(), 1);
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert_eq!(
                value_key.get(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    Clone::clone
                ),
                Ok(11)
            );
            // Serialized portals discard the source owner before destination load.
            let state = game.take_transferred_entity_state(lp, id);
            let source_entity = game.entity(lp, id).unwrap();
            game.entity_discard(lp, source_entity);
            game.native_removals_flush(lp);
            game.detach_entity(lp, id);
            assert!(source.lock().unwrap().snapshot(&key).is_empty());
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let moved = game.load_mob(lp, mob(uuid), None).unwrap();
            game.adopt_transferred_entity_state(lp, moved, state);
            assert_ne!(moved, id); // This route allocates; retained-id vehicles have their own arrival seam.
            assert_eq!(
                game.attachment_indexes[&Dim::Nether]
                    .lock()
                    .unwrap()
                    .snapshot(&key)
                    .len(),
                1
            );
            assert_eq!(
                value_key.get(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(moved),
                    Clone::clone
                ),
                Ok(11)
            );
            assert_eq!(
                row.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    12
                ),
                Err(mod_api::AttachmentRowError::StaleHolder)
            );
            assert_eq!(
                row.with_value(game.attachment_frame_borrow(), |value| *value)
                    .unwrap(),
                11
            );
            let moved_entity = game.entity(lp, moved).unwrap();
            game.entity_discard(lp, moved_entity);
            game.native_removals_flush(lp);
            assert!(
                game.attachment_indexes[&Dim::Nether]
                    .lock()
                    .unwrap()
                    .snapshot(&key)
                    .is_empty()
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_first_store_binds_and_nested_rollback_retires_authority() {
    use mod_api::AttachmentError;
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let uuid = [71, 72, 73, 74];
            let Tag::Compound(mut tag) = mob(uuid) else {
                unreachable!()
            };
            tag.remove(&sunrise_mod_runtime::attachments::ATTACHMENTS_KEY.into());
            let id = game.load_mob(lp, Tag::Compound(tag), None).unwrap();
            let holder = Holder::Entity(id);
            let mob_key = entity_key(lp, id).unwrap();
            assert_eq!(
                value_key.get_existing(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    |value| value.cloned()
                ),
                Ok(None)
            );
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key)
                    .unwrap()
                    .attachment_lifetime
                    .is_bound()
            );
            let result: Result<(), AttachmentError> =
                game.storage_transaction(lp, |host, lp, _| {
                    value_key.set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                        holder,
                        7,
                    )?;
                    let index = host.attachment_indexes[&Dim::Overworld].clone();
                    assert_eq!(
                        index
                            .lock()
                            .unwrap()
                            .snapshot(&("test".into(), "mana".into()))
                            .len(),
                        1
                    );
                    let inner: Result<(), AttachmentError> =
                        host.storage_transaction(lp, |host, lp, _| {
                            value_key.set(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                                holder,
                                8,
                            )?;
                            Err(AttachmentError::MissingHolder)
                        });
                    assert!(inner.is_err());
                    assert_eq!(
                        value_key.get_existing(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                            holder,
                            |value| value.cloned()
                        ),
                        Ok(Some(7))
                    );
                    let committed: Result<(), AttachmentError> =
                        host.storage_transaction(lp, |host, lp, _| {
                            value_key.set(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                                holder,
                                9,
                            )?;
                            Ok(())
                        });
                    committed?;
                    Err(AttachmentError::MissingHolder)
                });
            assert!(result.is_err());
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key)
                    .unwrap()
                    .attachment_lifetime
                    .is_bound()
            );
            assert!(!game.entity_attachments[&id].has_index_binding());
            let index = game.attachment_indexes[&Dim::Overworld].clone();
            assert!(
                index
                    .lock()
                    .unwrap()
                    .snapshot(&("test".into(), "mana".into()))
                    .is_empty()
            );
            value_key
                .set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    11,
                )
                .unwrap();
            assert!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key)
                    .unwrap()
                    .attachment_lifetime
                    .is_bound()
            );
            assert_eq!(
                sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                    .query(value_key)
                    .unwrap()
                    .iter()
                    .try_next()
                    .unwrap()
                    .unwrap()
                    .with_value(game.attachment_frame_borrow(), |value| *value),
                Ok(11)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_taken_store_refuses_without_writing_and_missing_store_refuses() {
    use mod_api::AttachmentError;
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let uuid = [81, 82, 83, 84];
            let Tag::Compound(mut tag) = mob(uuid) else {
                unreachable!()
            };
            tag.remove(&sunrise_mod_runtime::attachments::ATTACHMENTS_KEY.into());
            let id = game.load_mob(lp, Tag::Compound(tag), None).unwrap();
            let mob_key = entity_key(lp, id).unwrap();
            let taken = lp.common.lv.bodies.mobs.remove(mob_key).unwrap();
            assert_eq!(
                value_key.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    1
                ),
                Err(AttachmentError::HolderBusy)
            );
            assert!(
                !game
                    .entity_attachments
                    .get(&id)
                    .is_some_and(|map| map.has_index_binding())
            );
            lp.common.lv.bodies.mobs.insert(mob_key, taken);
            assert_eq!(
                value_key.get_existing(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    |value| value.cloned()
                ),
                Ok(None)
            );
            for id in [0, u32::MAX] {
                assert_eq!(
                    value_key.set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Entity(id),
                        1
                    ),
                    Err(AttachmentError::MissingHolder)
                );
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn tnt_with_real_lifetime_accepts_first_store() {
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            game.summon_with_nbt(lp, "minecraft:tnt", [0.5, 70.0, 0.5], "{}")
                .unwrap();
            let tnt_key = lp
                .common
                .lv
                .bodies
                .tnts
                .iter()
                .next()
                .map(|(key, _)| key)
                .unwrap();
            let id = lp.common.lv.store.base(tnt_key).unwrap().id.get();
            assert_eq!(
                value_key.set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    Holder::Entity(id),
                    7
                ),
                Ok(())
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_inner_first_binding_commit_outer_abort_invalidates_retained_row() {
    use mod_api::AttachmentError;
    with_mana_game(|game, value_key| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            let uuid = [91, 92, 93, 94];
            let Tag::Compound(mut tag) = mob(uuid) else {
                unreachable!()
            };
            tag.remove(&sunrise_mod_runtime::attachments::ATTACHMENTS_KEY.into());
            let id = game.load_mob(lp, Tag::Compound(tag), None).unwrap();
            let holder = Holder::Entity(id);
            let mob_key = entity_key(lp, id).unwrap();
            let mut retained = None;
            let result: Result<(), AttachmentError> =
                game.storage_transaction(lp, |host, lp, _| {
                    let parent_query =
                        sunrise_gameplay::game::server_side::ServerAt { g: host, lp }
                            .query(value_key)
                            .unwrap();
                    let inner: Result<(), AttachmentError> =
                        host.storage_transaction(lp, |host, lp, _| {
                            assert!(matches!(
                                parent_query.iter().try_next(),
                                Err(mod_api::AttachmentRowError::OutsideTransaction)
                            ));
                            value_key.set(
                                &mut sunrise_gameplay::game::server_side::ServerAt { g: host, lp },
                                holder,
                                13,
                            )?;
                            let query =
                                sunrise_gameplay::game::server_side::ServerAt { g: host, lp }
                                    .query_mut(value_key)
                                    .unwrap();
                            let row = query.iter().try_next().unwrap().unwrap();
                            assert_eq!(
                                row.with_value(
                                    sunrise_gameplay::game::server_side::ServerAt { g: host, lp }
                                        .attachment_read_scope()
                                        .unwrap(),
                                    |value| *value
                                ),
                                Ok(13)
                            );
                            retained = Some(query);
                            Ok(())
                        });
                    inner?;
                    assert!(parent_query.iter().try_next().unwrap().is_none());
                    assert!(matches!(
                        retained.as_ref().unwrap().iter().try_next(),
                        Err(mod_api::AttachmentRowError::OutsideTransaction)
                    ));
                    Err(AttachmentError::MissingHolder)
                });
            assert!(result.is_err());
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key)
                    .unwrap()
                    .attachment_lifetime
                    .is_bound()
            );
            let batch = retained.unwrap();
            assert!(matches!(
                batch.iter().try_next(),
                Err(mod_api::AttachmentRowError::OutsideTransaction)
            ));
            value_key
                .set(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    17,
                )
                .unwrap();
            assert!(matches!(
                batch.iter().try_next(),
                Err(mod_api::AttachmentRowError::OutsideTransaction)
            ));
            assert_eq!(
                value_key.get_existing(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    |value| value.cloned()
                ),
                Ok(Some(17))
            );
        });
    });
}
