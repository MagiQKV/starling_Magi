// Included in persist::tests to keep existing test paths stable.
#[test]
#[ignore = "daily"]
fn deferred_position_records_do_not_resurrect_a_rejected_duplicate_uuid() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let source = (32, 48);
            lp.common.lv.world.chunks.clear();
            lp.common
                .lv
                .world
                .chunks
                .insert(source, Arc::new(Chunk::empty(source.0, source.1)));
            let uuid = [2469, 0, 0, 2];
            let live = Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(
                        [512.0f64, 200.0, 768.0]
                            .into_iter()
                            .map(|value| Tag::Double(value.to_bits()))
                            .collect(),
                    ),
                ),
            ]);
            let id = game.load_mob(lp, live, None).unwrap();
            let duplicate = Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                ("Pos", Tag::String("invalid".into())),
            ]);
            lp.common.lv.world.queue_entity_nbt(source, vec![duplicate]);
            game.spawn_loaded_entities(lp);
            // Remove the original after disk admission has rejected the duplicate.
            let original = mod_api::EntityRef::new(
                game.native_lifecycle.epoch().unwrap(),
                mod_api::EntityId::new(id).unwrap(),
                mod_api::Incarnation::ENTITY,
            );
            assert!(game.entity_discard(lp, original));
            game.forget_entity(lp, id);
            let unloaded = game.entity_chunks(lp, &HashSet::from([source]), true);
            assert!(
                unloaded.iter().all(|(_, tags)| tags.is_empty()),
                "a rejected UUID must not be saved for a later retry"
            );
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            for (key, tags) in unloaded {
                lp.common.lv.world.queue_entity_nbt(key, tags);
            }
            game.spawn_loaded_entities(lp);
            assert!(game.target_with_uuid(lp, uuid).is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn malformed_position_from_a_distant_chunk_survives_save_and_unload() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let source = (32, 48);
            lp.common.lv.world.chunks.clear();
            lp.common
                .lv
                .world
                .chunks
                .insert(source, Arc::new(Chunk::empty(source.0, source.1)));
            let raw = Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("Pos", Tag::String("invalid".into())),
                ("UUID", Tag::IntArray(vec![2469, 0, 0, 1])),
                ("marker", Tag::Int(37)),
            ]);
            lp.common
                .lv
                .world
                .queue_entity_nbt(source, vec![raw.clone()]);
            game.spawn_loaded_entities(lp);
            let keys = HashSet::from([source]);
            let saved = game.entity_chunks(lp, &keys, false);
            assert_eq!(saved, vec![(source, vec![raw.clone()])]);
            assert!(
                saved.iter().all(|(key, _)| *key != (0, 0)),
                "never overwrite an unread origin chunk"
            );
            let unloaded = game.entity_chunks(lp, &keys, true);
            assert_eq!(unloaded, vec![(source, vec![raw])]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn neutral_mob_load_notifies_target_even_without_saved_anger() {
    use std::sync::{Arc, Mutex};

    struct Observe(Arc<Mutex<Vec<(u32, bool)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observe {
        fn living_change_target(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::LivingChangeTargetEvent<'_>,
        ) -> mod_api::Flow {
            assert!(event.mob.living().health(host).is_some());
            self.0.lock().unwrap().push((
                event.mob.entity().id().get(),
                event.original_target.is_none(),
            ));
            mod_api::Flow::Continue
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "observe",
        Box::new(Observe(observed.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let decoded = entity_nbt::mob_from_nbt(
                    &entity("minecraft:wolf"),
                    game.res.mob_types(),
                    300,
                    None,
                )
                .unwrap();
                assert_eq!(decoded.0.position(), Vec3::ZERO);
                let wolf = game.load_mob(lp, entity("minecraft:wolf"), None).unwrap();
                let golem = game
                    .load_mob(lp, entity("minecraft:iron_golem"), None)
                    .unwrap();
                let pig = game.load_mob(lp, entity("minecraft:pig"), None).unwrap();
                for id in [wolf, golem, pig] {
                    let key = entity_key(lp, id).unwrap();
                    assert_eq!(lp.common.lv.store.base(key).unwrap().position(), Vec3::ZERO);
                }
                assert_eq!(*observed.lock().unwrap(), [(wolf, true), (golem, true)]);
                // The same codec default applies when Pos cannot decode.
                for pos in [
                    Tag::String("invalid".into()),
                    Tag::List(vec![Tag::Double(1.0f64.to_bits())]),
                ] {
                    let raw =
                        Tag::compound([("id", Tag::String("minecraft:pig".into())), ("Pos", pos)]);
                    let id = game.load_mob(lp, raw, None).unwrap();
                    let key = entity_key(lp, id).unwrap();
                    assert_eq!(lp.common.lv.store.base(key).unwrap().position(), Vec3::ZERO);
                }
            })
        });
    });
}
