#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
mod refused_entity_unload {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use sunrise_gameplay::game::native_entity_refs::tests::{fixture_root, with_game_at};
    use sunrise_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };

    const CHUNK: (i32, i32) = (100, 100);

    #[derive(Clone)]
    struct Fallible {
        value: i32,
        fail: Arc<AtomicBool>,
    }
    static FALLIBLE: AttachmentType<Fallible> = AttachmentType {
        namespace: "refusal",
        name: "fallible",
        default: || Fallible {
            value: 0,
            fail: Arc::new(AtomicBool::new(false)),
        },
        codec: Some(AttachmentCodec {
            encode: |v: &Fallible, _| {
                if v.fail.load(Ordering::Relaxed) {
                    return Err(AttachmentError::Encode);
                }
                Ok(Some([("value".into(), Tag::Int(v.value))].into()))
            },
            decode: |c, _| match c.get_str("value") {
                Some(Tag::Int(value)) => Ok(Fallible {
                    value: *value,
                    fail: Arc::new(AtomicBool::new(false)),
                }),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync_codec: None,
    };

    pub(super) fn request(
        root: &std::path::Path,
    ) -> sunrise_gameplay::game::world_loading::WorldRequest {
        let rules = Arc::new(sunrise_game_data::gamerules::RuleRegistry::vanilla());
        let options = sunrise_sim::world_options::WorldOptions {
            world_type: sunrise_sim::save::WorldPreset::Flat,
            rules: sunrise_game_data::gamerules::GameRules::with_registry(rules.clone(), &[]),
            ..Default::default()
        };
        let mut request = sunrise_gameplay::game::world_loading::WorldRequest::new(
            "refusal",
            Some("refusal"),
            Some(1),
            true,
            Some(&options),
            rules,
        )
        .unwrap();
        request.save_root = root.to_owned();
        request
    }

    pub(super) fn pump_until(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        done: impl Fn(
            &sunrise_gameplay::game::ServerGame<'_>,
            &sunrise_gameplay::game::server_side::ServerTurn,
        ) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !done(game, lp) || lp.lv.streaming.busy() {
            assert!(Instant::now() < deadline, "streaming did not settle");
            lp.lv.streaming.wait(Duration::from_millis(5));
            game.server_update_world(lp);
        }
    }

    static SIBLING: AttachmentType<i32> = AttachmentType {
        namespace: "refusal",
        name: "sibling",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |v: &i32, _| Ok(Some([("value".into(), Tag::Int(*v))].into())),
            decode: |c, _| match c.get_str("value") {
                Some(Tag::Int(value)) => Ok(*value),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync_codec: None,
    };

    #[test]
    #[ignore = "daily"]
    fn an_unload_saves_the_entity_and_siblings_when_an_attachment_encode_fails() {
        let scratch = tempfile::tempdir().unwrap();
        mod_platform::testing::with_mods(Default::default(), || {
            with_game_at(fixture_root(), |game| {
                game.with_turn(|game, lp| {
                    game.load_world(lp, request(&scratch.path().join("save")))
                        .unwrap();
                    game.set_allow_commands(true);
                    assert!(game.run_command(lp, "forceload add 1600 1600"));
                    pump_until(game, lp, |_, lp| {
                        lp.common.lv.world.chunks.contains_key(&CHUNK)
                    });
                    game.tick_world(lp, true).unwrap();
                    let target = game
                        .summon_with_nbt(
                            lp,
                            "minecraft:armor_stand",
                            [1604.5, 100.0, 1604.5],
                            "{NoGravity:1b}",
                        )
                        .unwrap()
                        .unwrap();
                    let id = resident_target_id(game, lp, target).unwrap();

                    let fail = Arc::new(AtomicBool::new(false));
                    let map = game.entity_attachments.entry(id).or_default();
                    FALLIBLE
                        .set(
                            map,
                            Holder::Entity(id),
                            Fallible {
                                value: 7,
                                fail: fail.clone(),
                            },
                        )
                        .unwrap();
                    SIBLING.set(map, Holder::Entity(id), 19).unwrap();

                    // Save once while healthy so a prior on-disk value exists, then fail on unload:
                    // the failing key is skipped with no last-good fallback while sibling keys and
                    // the entity still save and the column unloads.
                    game.save_level(lp, true).unwrap();
                    fail.store(true, Ordering::Relaxed);

                    assert!(game.run_command(lp, "forceload remove 1600 1600"));
                    pump_until(game, lp, |_, lp| {
                        !lp.common.lv.world.chunks.contains_key(&CHUNK)
                    });
                    assert!(game.entity(lp, id).is_none());
                    lp.lv.save.0.flush().unwrap();
                    let records = lp.lv.save.0.load_entities(CHUNK.0, CHUNK.1).unwrap();
                    assert_eq!(records.len(), 1);
                    let Some(Tag::Compound(saved)) = records[0].get(ATTACHMENTS_KEY) else {
                        panic!("the entity saved without its sibling attachment");
                    };
                    let mut reloaded = Attachments::from_nbt(saved.clone());
                    assert!(
                        FALLIBLE
                            .get_existing(&mut reloaded, Holder::Entity(id))
                            .unwrap()
                            .is_none(),
                        "a failing encode is skipped with no last-good fallback"
                    );
                    assert_eq!(
                        SIBLING
                            .get_existing(&mut reloaded, Holder::Entity(id))
                            .unwrap(),
                        Some(19)
                    );
                });
            });
        });
    }
}
// Test module extracted without changing its logical path.
#[cfg(test)]
use super::*;
#[cfg(test)]
use std::collections::HashSet;
use std::sync::Arc;
#[cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
#[cfg(test)]
use sunrise_game_data::scoreboard::Scoreboard;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
#[cfg(test)]
use sunrise_mod_runtime::attachments::ATTACHMENTS_KEY;

#[cfg(test)]
use sunrise_gameplay::game::persist::{
    EntitySnapshot, ORB_LIVE, add_passengers, drop_unleashable_leash, join_saved_team, mark_fresh,
    parent_vehicle_root, read_attachments, root_vehicle_tag, take_fresh, vehicle_tree,
    with_raw_over, write_attachments,
};
use sunrise_gameplay_common::world_biomes;
#[cfg(test)]
use sunrise_sim::entity_nbt;
use sunrise_sim::save::ChunkExtras;
use sunrise_sim::save::text;

#[cfg(test)]
include!("position_load_tests.rs");

#[test]
#[ignore = "daily"]
fn terrain_unload_keeps_entities_in_a_pending_entity_chunk() {
    use sunrise_gameplay::game::native_entity_refs::tests::{fixture_root, with_game_at};
    use sunrise_sim::save::{LevelShape, SaveDir};

    // Chunks outside spawn in separate regions (r.1.0.mca and r.3.0.mca), far
    // enough apart that forceloading one does not load the other.
    let a = (63, 0);
    let b = (96, 0);
    let at_a = [1012.0, 64.0, 4.0];
    let at_b: [f64; 3] = [1540.0, 64.0, 4.0];
    let scratch = tempfile::tempdir().unwrap();
    let save_root = scratch.path().join("save");
    let stored = Tag::compound([
        ("id", Tag::String("minecraft:text_display".into())),
        ("UUID", Tag::IntArray(vec![0, 0, 0, 1])),
        (
            "Pos",
            Tag::List(at_b.into_iter().map(|v| Tag::Double(v.to_bits())).collect()),
        ),
    ]);
    let mut dim_root = None;

    mod_platform::testing::with_mods(Default::default(), || {
        with_game_at(fixture_root(), |game| {
            game.with_turn(|game, lp| {
                game.load_world(lp, refused_entity_unload::request(&save_root))
                    .unwrap();
                game.set_allow_commands(true);
                let root = lp.lv.save.0.root.clone();
                dim_root = Some(root.clone());

                // Seed B's entity region on disk and corrupt its record before the
                // server ever touches B.
                SaveDir::new(root.clone(), LevelShape::OVERWORLD, None)
                    .save_entities(vec![(b, vec![stored.clone()])])
                    .unwrap();
                let region = root.join("entities/r.3.0.mca");
                let saved = std::fs::read(&region).unwrap();
                let mut broken = saved.clone();
                let sector = u32::from_be_bytes(saved[..4].try_into().unwrap()) >> 8;
                let compression = sector as usize * 4096 + 4;
                // Make B fail decompression regardless of the configured save compression.
                broken[compression..][..2]
                    .copy_from_slice(&[sunrise_world::compression::Compression::Zlib as u8, 0]);
                std::fs::write(&region, &broken).unwrap();

                // Load A, summon a live display there, and save it to A's region.
                assert!(game.run_command(lp, "forceload add 1012 4"));
                refused_entity_unload::pump_until(game, lp, |_, lp| {
                    lp.common.lv.world.chunks.contains_key(&a)
                });
                game.tick_world(lp, true).unwrap();
                let target = game
                    .summon_with_nbt(lp, "minecraft:text_display", at_a, "{UUID:[I;0,0,0,2]}")
                    .unwrap()
                    .unwrap();
                let display = game
                    .entity(lp, resident_target_id(game, lp, target).unwrap())
                    .unwrap();
                game.save_entities(lp, true).unwrap();
                assert_eq!(lp.lv.save.0.load_entities(a.0, a.1).unwrap().len(), 1);

                // Load B through streaming so its corrupt entity record fails to
                // read and latches B pending, then move the live display into B.
                assert!(game.run_command(lp, "forceload add 1540 4"));
                refused_entity_unload::pump_until(game, lp, |_, lp| {
                    lp.common.lv.world.chunks.contains_key(&b)
                });
                assert!(lp.lv.save.0.is_entity_read_failed(b.0, b.1));
                assert!(display.teleport_to(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    at_b,
                    None
                ));

                // Unload both A and B through `server_update_world`: both terrain
                // columns unload, A's old record clears, B's bytes stay untouched,
                // and the live display remains in B.
                assert!(game.run_command(lp, "forceload remove 1012 4"));
                assert!(game.run_command(lp, "forceload remove 1540 4"));
                refused_entity_unload::pump_until(game, lp, |_, lp| {
                    !lp.common.lv.world.chunks.contains_key(&a)
                        && !lp.common.lv.world.chunks.contains_key(&b)
                });
                lp.lv.save.0.flush().unwrap();
                assert_eq!(
                    display.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(at_b)
                );
                assert!(lp.lv.save.0.load_entities(a.0, a.1).unwrap().is_empty());
                assert_eq!(std::fs::read(&region).unwrap(), broken);

                // An autosave while the display is still in the unloaded pending
                // column must succeed without reopening or overwriting B's record.
                game.save_all_levels(lp, false).unwrap();
                lp.lv.save.0.flush().unwrap();
                assert_eq!(
                    display.position(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(at_b)
                );
                assert!(!lp.common.lv.world.chunks.contains_key(&b));
                assert!(!lp.common.lv.persist.hidden_entity_sections.contains(&b));
                assert_eq!(std::fs::read(&region).unwrap(), broken);

                // Keep the unread record intact. The live display can be saved
                // once it moves back out of the failed entity chunk.
                std::fs::write(&region, &saved).unwrap();
                assert!(game.run_command(lp, "forceload add 1012 4"));
                refused_entity_unload::pump_until(game, lp, |_, lp| {
                    lp.common.lv.world.chunks.contains_key(&a)
                });
                assert!(display.teleport_to(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    at_a,
                    None
                ));
                game.save_entities(lp, true).unwrap();
            });
        });
    });
    let reopened = SaveDir::new(dim_root.unwrap(), LevelShape::OVERWORLD, None);
    let live = reopened.load_entities(a.0, a.1).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(entity_nbt::uuid(&live[0]), Some([0, 0, 0, 2]));
    assert_eq!(reopened.load_entities(b.0, b.1).unwrap(), vec![stored]);
}

#[cfg(test)]
mod transient_entities {
    use super::*;
    use mod_api::EntityRef;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
    };

    fn with_server(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        mod_platform::testing::with_mods(Default::default(), || {
            with_game(|game| {
                game.with_turn(|_game, lp| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                });
                test(game);
            });
        });
    }

    fn display(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> EntityRef {
        let target = game
            .summon_with_nbt(lp, "minecraft:text_display", [4.0, 64.0, 4.0], "{}")
            .unwrap()
            .unwrap();
        game.entity(lp, resident_target_id(game, lp, target).unwrap())
            .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn a_transient_display_is_live_and_can_resume_saving_with_its_uuid() {
        with_server(|game| {
            game.with_turn(|game, lp| {
                let display = display(game, lp);
                let chunks = HashSet::from([(0, 0)]);
                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
                assert_eq!(game.entity(lp, display.id().into()), Some(display));
                let uuid =
                    sunrise_sim::lan::playerdata::uuid_ints(game.entity_uuid(lp, display).unwrap());
                assert_eq!(
                    game.entity_chunks(lp, &chunks, false),
                    vec![((0, 0), vec![])]
                );
                let (capture, _) =
                    game.snapshot_entity_chunks(lp, &chunks, EntitySnapshot::Structure);
                assert_eq!(capture[0].1.len(), 1);
                assert_eq!(entity_nbt::uuid(&capture[0].1[0]), Some(uuid));

                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        true
                    ),
                    Ok(true)
                );
                let restored = game.entity_chunks(lp, &chunks, false);
                assert_eq!(restored[0].1.len(), 1);
                assert_eq!(entity_nbt::uuid(&restored[0].1[0]), Some(uuid));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn unloading_a_transient_display_erases_its_old_record() {
        with_server(|game| {
            game.with_turn(|game, lp| {
                let display = display(game, lp);
                game.save_entities(lp, true).unwrap();
                assert_eq!(lp.lv.save.0.load_entities(0, 0).unwrap().len(), 1);
                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
                assert_eq!(
                    lp.lv.save.0.load_entities(0, 0).unwrap().len(),
                    1,
                    "setting the flag does not rewrite an old snapshot"
                );

                let chunk = lp.common.lv.world.chunks.remove(&(0, 0)).unwrap();
                let keys = HashSet::from([(0, 0)]);
                let (records, _) = game.unloading_entity_snapshots(lp, &keys);
                lp.lv.save.0.save_entities_later(records).unwrap();
                game.remove_unloading_entities(lp, &keys);
                lp.lv.save.0.flush().unwrap();
                assert_eq!(game.entity(lp, display.id().into()), None);
                let records = lp.lv.save.0.load_entities(0, 0).unwrap();
                assert!(records.is_empty());
                lp.common.lv.world.chunks.insert((0, 0), chunk);
                lp.common.lv.world.queue_entity_nbt((0, 0), records);
                game.spawn_loaded_entities(lp);
                assert!(lp.common.lv.bodies.others.iter().next().is_none());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_root_controls_chunk_and_player_vehicle_saves_but_not_logout_removal() {
        with_server(|game| {
            game.with_turn(|game, lp| {
                let root = game
                    .summon_with_nbt(
                        lp,
                        "minecraft:pig",
                        [4.0, 64.0, 4.0],
                        r#"{Passengers:[{id:"minecraft:chicken",UUID:[I;0,0,0,321]}]}"#,
                    )
                    .unwrap()
                    .unwrap();
                let root = game
                    .entity(lp, resident_target_id(game, lp, root).unwrap())
                    .unwrap();
                let rider = game.mob_passenger_ids(lp, root.id().into())[0];
                let chunks = HashSet::from([(0, 0)]);
                assert_eq!(
                    game.entity(lp, rider).unwrap().set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
                let saved = game.entity_chunks(lp, &chunks, false);
                let Some(Tag::List(passengers)) = saved[0].1[0].get("Passengers") else {
                    panic!("marking the rider alone must not drop it from its vehicle");
                };
                assert_eq!(entity_nbt::uuid(&passengers[0]), Some([0, 0, 0, 321]));
                let (wrapper, attach) =
                    game.snapshot_parent_vehicle(lp, rider, &[], false).unwrap();
                assert_eq!(attach, [0, 0, 0, 321]);
                assert_eq!(
                    wrapper
                        .get("Entity")
                        .and_then(|tree| tree.get("Passengers")),
                    Some(&Tag::List(passengers.clone()))
                );

                assert_eq!(
                    root.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(true)
                );
                assert_eq!(
                    game.entity_chunks(lp, &chunks, false),
                    vec![((0, 0), vec![])]
                );
                assert_eq!(game.snapshot_parent_vehicle(lp, rider, &[], false), None);
                assert!(game.entity(lp, root.id().into()).is_some());
                assert_eq!(game.snapshot_parent_vehicle(lp, rider, &[], true), None);
                assert_eq!(game.entity(lp, root.id().into()), None);
                assert_eq!(game.entity(lp, rider), None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_persistence_write_refuses_players_stale_handles_clients_and_setup() {
        with_server(|game| {
            game.with_turn(|game, lp| {
                let display = display(game, lp);
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::ZERO,
                    ));
                bind_local_player(game, lp, 100, 25);
                let player = game.entity(lp, 100).unwrap();
                assert_eq!(
                    player.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(false)
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(false)
                );
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
                assert!(
                    display.discard(&mut sunrise_gameplay::game::server_side::ServerAt {
                        g: game,
                        lp
                    })
                );
                assert_eq!(
                    display.set_persistent(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        false
                    ),
                    Ok(false)
                );
            });
        });
    }
}

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn resident_target_id(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    target: sunrise_gameplay_common::game::commands_common::Target,
) -> Option<u32> {
    use sunrise_gameplay_common::game::side_ops::world::SideOps as _;
    sunrise_gameplay::game::server_side::ServerState::side_resident_target_id(lp, game, target)
}

fn sole_orb_fire_ticks(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> i32 {
    let (key, _) = lp.common.lv.bodies.orbs.iter().next().unwrap();
    lp.common.lv.store.base(key).unwrap().fire_ticks
}

fn sole_orb_id(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> u32 {
    let (key, _) = lp.common.lv.bodies.orbs.iter().next().unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

#[test]
#[ignore = "daily"]
fn neutral_load_restores_only_the_saved_live_target_with_or_without_listeners() {
    use std::sync::{Arc, Mutex};

    struct Observe(Arc<Mutex<Vec<(u32, Option<u32>)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observe {
        fn living_change_target(
            &self,
            _host: &dyn mod_api::Host,
            event: &mut mod_api::LivingChangeTargetEvent<'_>,
        ) -> mod_api::Flow {
            self.0.lock().unwrap().push((
                event.mob.entity().id().get(),
                event
                    .original_target
                    .map(|target| target.entity().id().get()),
            ));
            mod_api::Flow::Continue
        }
    }

    fn check(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        observed: Option<&Mutex<Vec<(u32, Option<u32>)>>>,
    ) {
        let uuid = [274, 0, 0, 1];
        let entity_at_origin = |kind: &str| {
            let mut mob = entity(kind);
            if let Tag::Compound(ref mut tag) = mob {
                tag.insert(
                    "Pos".into(),
                    Tag::List(vec![Tag::Double(0), Tag::Double(0), Tag::Double(0)]),
                );
            }
            mob
        };
        let mut zombie = entity_at_origin("minecraft:zombie");
        if let Tag::Compound(ref mut tag) = zombie {
            tag.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        let zombie = game.load_mob(lp, zombie, None).unwrap();
        let saved_neutral = |kind: &str, target: [i32; 4]| {
            let mut mob = entity_at_origin(kind);
            if let Tag::Compound(ref mut tag) = mob {
                // Vanilla reads the target even when the anger timer expired.
                tag.insert("angry_at".into(), Tag::IntArray(target.to_vec()));
                tag.insert("anger_end_time".into(), Tag::Long(-1));
            }
            mob
        };
        let live = game
            .load_mob(lp, saved_neutral("minecraft:iron_golem", uuid), None)
            .unwrap();
        let absent = game
            .load_mob(
                lp,
                saved_neutral("minecraft:iron_golem", [274, 0, 0, 2]),
                None,
            )
            .unwrap();
        let enderman = game
            .load_mob(lp, saved_neutral("minecraft:enderman", uuid), None)
            .unwrap();
        assert_eq!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(entity_key(lp, live).unwrap())
                .unwrap()
                .ai
                .target,
            Some(sunrise_sim::mobs::Who::Mob(zombie))
        );
        assert_eq!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(entity_key(lp, absent).unwrap())
                .unwrap()
                .ai
                .target,
            None,
            "an offline UUID must never become a different player"
        );
        let enderman_state = lp
            .common
            .lv
            .bodies
            .mobs
            .get(entity_key(lp, enderman).unwrap())
            .unwrap();
        assert_eq!(
            enderman_state.ai.target,
            Some(sunrise_sim::mobs::Who::Mob(zombie))
        );
        assert!(
            enderman_state.extra.flag,
            "Enderman.setTarget must open its mouth"
        );
        if let Some(observed) = observed {
            assert_eq!(
                *observed.lock().unwrap(),
                [
                    (live, Some(zombie)),
                    (absent, None),
                    (enderman, Some(zombie))
                ]
            );
        }
    }

    super::super::native_entity_refs::tests::with_resident_game(|game| {
        game.with_turn(|game, lp| check(game, lp, None))
    });
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "observe",
        Box::new(Observe(observed.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| check(game, lp, Some(&*observed)))
        });
    });
}

#[test]
#[ignore = "daily"]
fn resident_other_and_fangs_load_tick_and_reset() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common.lv.bodies.others = Default::default();
            lp.common.lv.bodies.fangs = Default::default();
            let tag = |kind| {
                let mut tag = entity(kind);
                if let Tag::Compound(c) = &mut tag {
                    c.insert(
                        "Pos".into(),
                        Tag::List(vec![
                            Tag::Double(0.0_f64.to_bits()),
                            Tag::Double(80.0_f64.to_bits()),
                            Tag::Double(0.0_f64.to_bits()),
                        ]),
                    );
                    c.insert("Warmup".into(), Tag::Int(40));
                }
                tag
            };
            let id = game
                .load_other(lp, tag("minecraft:marker"), "minecraft:marker")
                .unwrap();
            let other = lp
                .common
                .lv
                .bodies
                .others
                .get(entity_key(lp, id).unwrap())
                .unwrap();
            assert_eq!(other.id, id);
            game.load_unlisted(
                lp,
                (0, 0),
                "minecraft:evoker_fangs",
                None,
                tag("minecraft:evoker_fangs"),
            )
            .unwrap();
            let survivor = lp.common.lv.bodies.fangs.iter().next().unwrap().0;
            game.add_fangs(lp, [0.0, 80.0, 0.0], 0.0, -30, 0);
            let spent = lp
                .common
                .lv
                .bodies
                .fangs
                .iter()
                .map(|(key, _)| key)
                .find(|&key| key != survivor)
                .unwrap();
            let fangs = lp.common.lv.bodies.fangs.get_mut(spent).unwrap();
            fangs.life = 0;
            fangs.started = true;
            game.tick_fangs_now(lp).unwrap();
            assert_eq!(lp.common.lv.bodies.fangs.iter().len(), 1);
            let (key, fangs) = lp.common.lv.bodies.fangs.iter().next().unwrap();
            assert_eq!(key, survivor);
            assert_eq!(fangs.warmup, 39);
        });
    });
}

#[test]
#[ignore = "daily"]
fn comparator_and_hopper_live_state_survives_chunk_reload() {
    run_comparator_and_hopper_live_state_survives_chunk_reload();
}

pub(crate) fn run_comparator_and_hopper_live_state_survives_chunk_reload() {
    use crate::game::load_resources;
    use crate::settings::Settings;
    use sunrise_gameplay_common::game::{Options, Progress};
    use sunrise_items::items::ItemStack;
    use sunrise_level::containers::BlockEntity;
    use sunrise_sim::save;
    fn cooldown(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
    ) -> i32 {
        match game
            .block_entity_nbt(lp, [3, 64, 3])
            .unwrap()
            .get("TransferCooldown")
        {
            Some(Tag::Int(value)) => *value,
            _ => -1,
        }
    }
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.headless = true;
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    let comparator = BlockPos::new(1, 64, 1);
    let hopper = (3, 64, 3);
    let barrel = (3, 63, 3);
    let mut chunk = Chunk::empty(0, 0);
    game.with_turn(|game, lp| {
        for (p, name) in [
            ((1, 64, 1), "minecraft:comparator"),
            (hopper, "minecraft:hopper"),
            (barrel, "minecraft:barrel"),
            ((1, 64, 0), "minecraft:redstone_block"),
            ((1, 63, 1), "minecraft:stone"),
        ] {
            chunk.set(
                p.0,
                p.1,
                p.2,
                game.pack.assets.registry.default_state(name).unwrap().0,
            );
        }
        let raw = |id: &str, p: (i32, i32, i32), key: &str, value: i32| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("x", Tag::Int(p.0)),
                ("y", Tag::Int(p.1)),
                ("z", Tag::Int(p.2)),
                (key, Tag::Int(value)),
                (
                    "components",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::compound([("mark", Tag::String("preserved".into()))]),
                    )]),
                ),
            ])
        };
        let mut extras = ChunkExtras::default();
        extras
            .block_entities
            .push(raw("minecraft:comparator", (1, 64, 1), "OutputSignal", 3));
        extras.block_entity_sources.push((
            hopper,
            raw("minecraft:hopper", hopper, "TransferCooldown", 22),
        ));
        chunk.saved = Some(Arc::new(extras));
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
        lp.common.lv.world.block_entities.insert(
            hopper,
            BlockEntity::Chest(vec![Some(ItemStack::new("minecraft:stone", 64)); 5]),
        );
        lp.common
            .lv
            .world
            .block_entities
            .insert(barrel, BlockEntity::Chest(vec![None; 27]));
        let mut trace = Vec::new();
        for (index, value) in [
            None,
            Some(Tag::Byte(-1)),
            Some(Tag::Short(23)),
            Some(Tag::Int(i32::MIN)),
            Some(Tag::Long(4_294_967_297)),
            Some(Tag::Float((-1.5f32).to_bits())),
            Some(Tag::Double(15.75f64.to_bits())),
            Some(Tag::String("wrong".into())),
        ]
        .into_iter()
        .enumerate()
        {
            let mut extra = ChunkExtras::default();
            let mut c = raw("minecraft:comparator", (1, 64, 1), "OutputSignal", 0);
            let mut h = raw("minecraft:hopper", hopper, "TransferCooldown", -1);
            for (tag, field) in [(&mut c, "OutputSignal"), (&mut h, "TransferCooldown")] {
                if let Tag::Compound(map) = tag {
                    match &value {
                        Some(v) => {
                            map.insert(field.into(), v.clone());
                        }
                        None => {
                            map.remove(&field.into());
                        }
                    }
                }
            }
            extra.block_entities.push(c);
            extra.block_entity_sources.push((hopper, h));
            let old = Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap())
                .saved
                .replace(Arc::new(extra));
            game.register_chunk_ticks(lp, (0, 0));
            trace.push(format!(
                "integer {index} {} {}",
                lp.common
                    .lv
                    .block_ticks
                    .comparator_outputs
                    .get(&comparator)
                    .copied()
                    .unwrap_or(0),
                cooldown(game, lp)
            ));
            Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap()).saved = old;
        }
        game.sync_tick_chunks(lp);
        assert_eq!(
            lp.common
                .lv
                .block_ticks
                .comparator_outputs
                .get(&comparator)
                .copied()
                .unwrap_or(0),
            3,
            "restored comparator output"
        );
        assert_eq!(cooldown(game, lp), 22);
        // A real circuit update and transfer change both values since load.
        game.with_level(lp, |b, level, ticks| {
            b.scheduled_block_tick(level, ticks, comparator)
        });
        assert_eq!(lp.common.lv.block_ticks.comparator_outputs[&comparator], 15);
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command_quietly(lp, "data merge block 3 64 3 {TransferCooldown:0}"));
        for _ in 0..5 {
            game.level_data.game_time += 1;
            game.tick_hopper(lp, hopper);
        }
        assert_eq!(cooldown(game, lp), 4);
        lp.common
            .lv
            .world
            .block_entities
            .insert(barrel, BlockEntity::Chest(vec![None; 27]));
        let batch = game.with_entities(lp, lp.common.lv.world.chunks.values());
        let encoded = save::encode(
            &batch[0],
            game.pack.assets.registry,
            world_biomes!(game),
            &Default::default(),
        );
        // Streaming removes the resident chunk before preparing its save.
        let resident = lp.common.lv.world.chunks.remove(&(0, 0)).unwrap();
        let unloaded = game.with_entities(lp, [&resident]);
        assert_eq!(
            save::encode(
                &unloaded[0],
                game.pack.assets.registry,
                world_biomes!(game),
                game.res.items()
            )
            .tag,
            encoded.tag
        );
        lp.common.lv.world.chunks.insert((0, 0), resident);
        let Some(Tag::List(tags)) = encoded.tag.get("block_entities") else {
            panic!("missing entities")
        };
        for (id, key, expected) in [
            ("minecraft:comparator", "OutputSignal", 15),
            ("minecraft:hopper", "TransferCooldown", 4),
        ] {
            let tag = tags
                .iter()
                .find(|t| text(t.get("id")).as_deref() == Some(id))
                .unwrap();
            assert_eq!(tag.get(key), Some(&Tag::Int(expected)), "{id} live save");
            assert_eq!(
                text(
                    tag.get("components")
                        .unwrap()
                        .get("minecraft:custom_data")
                        .unwrap()
                        .get("mark")
                )
                .as_deref(),
                Some("preserved")
            );
        }
        // Snapshotting must not rewrite either the source chunk or its raw NBT.
        assert_eq!(
            lp.common.lv.world.chunks[&(0, 0)]
                .saved
                .as_ref()
                .unwrap()
                .block_entity_sources[0]
                .1
                .get("TransferCooldown"),
            Some(&Tag::Int(22))
        );
        let restored =
            save::decode(&encoded, game.pack.assets.registry, world_biomes!(game)).unwrap();
        lp.common.lv.world.block_entities.clear();
        for (p, entity) in &restored.block_entities {
            lp.common.lv.world.block_entities.insert(*p, entity.clone());
        }
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(restored));
        lp.lv.hoppers.clear();
        lp.common.lv.block_ticks = sunrise_world::level::Ticks::new(0);
        lp.lv.tick_chunks.clear();
        // Frozen: data must already show the saved values before any tick.
        assert_eq!(
            game.block_entity_nbt(lp, [1, 64, 1])
                .unwrap()
                .get("OutputSignal"),
            Some(&Tag::Int(15))
        );
        assert_eq!(
            game.block_entity_nbt(lp, [3, 64, 3])
                .unwrap()
                .get("TransferCooldown"),
            Some(&Tag::Int(4))
        );
        game.sync_tick_chunks(lp);
        println!("persistence state 15 {} 0", cooldown(game, lp));
        trace.push("state 15 4 0".to_owned());
        for tick in 1..=6 {
            game.level_data.game_time += 1;
            game.tick_hopper(lp, hopper);
            let BlockEntity::Chest(items) = lp.common.lv.world.block_entities.get(&barrel).unwrap()
            else {
                panic!("barrel")
            };
            let count: u32 = items.iter().flatten().map(|s| s.count).sum();
            assert_eq!(count, u32::from(tick >= 4), "transfer tick {tick}");
            let line = format!("tick {tick} {} {count}", cooldown(game, lp));
            println!("persistence {line}");
            trace.push(line);
        }
        if let Some(path) = std::env::var_os("SUNRISE_PERSISTENCE_ORACLE") {
            assert_eq!(
                trace.join("\n"),
                std::fs::read_to_string(path).unwrap().trim()
            );
        }
        lp.common.lv.world.chunks.clear();
        game.sync_tick_chunks(lp);
        assert!(!lp.lv.hoppers.contains_key(&hopper));
        assert!(
            !lp.common
                .lv
                .block_ticks
                .comparator_outputs
                .contains_key(&comparator)
        );
    });
}

#[cfg(test)]
const MOUNT: [i32; 4] = [1, 2, 3, 4];

#[test]
#[ignore = "daily"]
fn deferred_zombie_finalization_keeps_unknown_profession_through_save_and_cure() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let mut tag = entity("minecraft:zombie_villager");
            if let Tag::Compound(c) = &mut tag {
                c.insert("sunrise:finalize".into(), Tag::Byte(1));
                c.insert(
                    "Pos".into(),
                    Tag::List(vec![
                        Tag::Double(0.0_f64.to_bits()),
                        Tag::Double(64.0_f64.to_bits()),
                        Tag::Double(0.0_f64.to_bits()),
                    ]),
                );
                c.insert(
                    "VillagerData".into(),
                    Tag::compound([
                        ("type", Tag::String("minecraft:plains".into())),
                        ("profession", Tag::String("example:engineer".into())),
                        ("level", Tag::Int(1)),
                    ]),
                );
            }
            let id = game.load_mob(lp, tag, None).unwrap();
            let key = entity_key(lp, id).unwrap();
            let zombie = lp.common.lv.bodies.mobs.get(key).unwrap();
            let zombie_base = *lp.common.lv.store.base(key).unwrap();
            let zombie_synced =
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
            assert_eq!(zombie.extra.profession.id(), "example:engineer");
            let saved = entity_nbt::mob_to_nbt(
                zombie,
                &zombie_base,
                zombie_synced,
                None,
                Some(game.pack.assets.registry),
                |_| None,
                &Default::default(),
            );
            let (_, restored, restored_synced) = entity_nbt::mob_from_nbt(
                &saved,
                game.res.mob_types(),
                id,
                Some(game.pack.assets.registry),
            )
            .unwrap();
            let mut cured = sunrise_sim::mobs::Mob::new(
                game.res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone(),
                0.0,
            );
            let mut cured_base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(id + 1).unwrap(),
                cured.kind.type_key,
                [0, 0, 0, 1],
                Vec3::ZERO,
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            let mut cured_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&cured, None);
            sunrise_gameplay::game::server_side::zombie_villagers::convert_to_villager(
                &restored,
                &zombie_base,
                restored_synced.read(),
                &mut cured,
                &mut cured_base,
                &mut cured_synced,
                false,
            );
            assert_eq!(cured.extra.profession.id(), "example:engineer");
        });
    });
}

#[test]
fn a_saved_team_is_joined_only_when_the_scoreboard_has_it() {
    let mut board = Scoreboard::default();
    board.add_team("red");
    let with_team = |team: &str| {
        let mut t = entity("minecraft:zombie");
        if let Tag::Compound(c) = &mut t {
            c.insert("Team".into(), Tag::String(team.into()));
        }
        t
    };
    let name = "00000001-0002-0003-0004-000000000005";
    assert!(join_saved_team(&mut board, name, &with_team("red")));
    assert_eq!(
        board.players_team(name).map(|t| t.name.as_str()),
        Some("red")
    );
    // A team the scoreboard doesn't have is ignored, and the entity
    // stays on its team.
    assert!(!join_saved_team(&mut board, name, &with_team("blue")));
    assert_eq!(
        board.players_team(name).map(|t| t.name.as_str()),
        Some("red")
    );
    assert!(!join_saved_team(
        &mut board,
        "other",
        &entity("minecraft:zombie")
    ));
    assert!(board.players_team("other").is_none());
}

#[test]
fn only_mobs_and_boats_keep_a_leash_tag() {
    let with_leash = |kind: &str| {
        let mut t = entity(kind);
        if let Tag::Compound(c) = &mut t {
            c.insert("leash".into(), Tag::IntArray(vec![6, 100, 0]));
        }
        t
    };
    let has = |t: &Tag| t.get("leash").is_some();
    for kind in [
        "minecraft:armor_stand",
        "minecraft:minecart",
        "minecraft:tnt",
        "minecraft:item",
    ] {
        let mut t = with_leash(kind);
        drop_unleashable_leash(&mut t, kind, false);
        assert!(!has(&t), "{kind}");
    }
    let mut cow = with_leash("minecraft:cow");
    drop_unleashable_leash(&mut cow, "minecraft:cow", true);
    assert!(has(&cow));
    let mut boat = with_leash("minecraft:oak_boat");
    drop_unleashable_leash(&mut boat, "minecraft:oak_boat", false);
    assert!(has(&boat));
}

#[cfg(test)]
fn entity(kind: &str) -> Tag {
    Tag::compound([("id", Tag::String(kind.into()))])
}
#[cfg(test)]
fn passengers(tag: &Tag) -> Vec<String> {
    match tag.get("Passengers") {
        Some(Tag::List(l)) => l.iter().filter_map(entity_nbt::kind).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn entity_attachment_boundary_does_not_alias_equal_uuid_passengers() {
    use sunrise_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };
    let key = AttachmentType {
        namespace: "test",
        name: "counter",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32, _| Ok(Some([("count".into(), Tag::Int(*n))].into())),
            decode: |c, _| match c.get_str("count") {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync_codec: None,
    };
    let root_id = [1, 2, 3, 4];
    let child_id = root_id;
    let mut data = Attachments::default();
    key.set(&mut data, Holder::Level, 29).unwrap();
    let mut maps = sunrise_gameplay_common::game::native_collider_state::EntityMaps::default();
    maps.insert(12, data);
    let mut root = Tag::compound([
        ("UUID", Tag::IntArray(root_id.to_vec())),
        (
            "Passengers",
            Tag::List(vec![Tag::compound([(
                "UUID",
                Tag::IntArray(child_id.to_vec()),
            )])]),
        ),
    ]);
    write_attachments(
        &mut root,
        12,
        &maps,
        sunrise_mod_runtime::attachments::CodecContext::empty(),
    );
    let Some(Tag::List(children)) = root.get("Passengers") else {
        panic!("passenger missing");
    };
    assert!(children[0].get(ATTACHMENTS_KEY).is_none());
    let mut loaded = HashMap::new();
    read_attachments(&root, 12, &mut loaded, false);
    assert_eq!(key.get(loaded.get_mut(&12).unwrap(), Holder::Level), Ok(29));
}

/// `remember_uuid`'s read: a map an `entity_constructing` listener made just now takes the
/// saved values over its own (`Entity.load` after the constructor), a live map that came
/// with the entity keeps its values, and no map at all is the saved one.
#[test]
fn saved_attachments_read_over_a_constructed_map_but_not_a_live_one() {
    use sunrise_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };
    fn key(name: &'static str) -> AttachmentType<i32> {
        AttachmentType {
            namespace: "test",
            name,
            default: || 0,
            codec: Some(AttachmentCodec {
                encode: |n: &i32, _| Ok(Some([("count".into(), Tag::Int(*n))].into())),
                decode: |c, _| match c.get_str("count") {
                    Some(Tag::Int(n)) => Ok(*n),
                    _ => Err(AttachmentError::Decode),
                },
            }),
            copy_on_death: false,
            sync_codec: None,
        }
    }
    let (saved, unsaved) = (key("saved"), key("unsaved"));
    let uuid = [1, 2, 3, 4];
    let mut data = Attachments::default();
    saved.set(&mut data, Holder::Level, 7).unwrap();
    let tag = Tag::compound([
        ("UUID", Tag::IntArray(uuid.to_vec())),
        (
            ATTACHMENTS_KEY,
            Tag::Compound(
                data.try_to_nbt(sunrise_mod_runtime::attachments::CodecContext::empty())
                    .unwrap(),
            ),
        ),
    ]);
    let listener = || {
        let mut map = Attachments::default();
        saved.set(&mut map, Holder::Level, 41).unwrap();
        unsaved.set(&mut map, Holder::Level, 41).unwrap();
        HashMap::from([(12, map)])
    };

    let mut constructed = listener();
    read_attachments(&tag, 12, &mut constructed, false);
    let map = constructed.get_mut(&12).unwrap();
    assert_eq!(saved.get(map, Holder::Level), Ok(7));
    assert_eq!(unsaved.get(map, Holder::Level), Ok(41));

    let mut live = listener();
    read_attachments(&tag, 12, &mut live, true);
    assert_eq!(saved.get(live.get_mut(&12).unwrap(), Holder::Level), Ok(41));

    let mut none = HashMap::new();
    read_attachments(&tag, 12, &mut none, false);
    let map = none.get_mut(&12).unwrap();
    assert_eq!(saved.get(map, Holder::Level), Ok(7));
    assert_eq!(unsaved.get(map, Holder::Level), Ok(0));
}

fn live_id_with_uuid(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    uuid: [i32; 4],
) -> Option<u32> {
    lp.common
        .lv
        .store
        .iter_live_bases()
        .find(|(_, base)| base.uuid == uuid)
        .map(|(_, base)| base.id.get())
}

/// Entities as a save before every entity held attachments wrote them (a vanilla compound
/// with its `UUID`, and `sunrise:attachments` where the mod set one), loaded and saved again:
/// each comes back on the entity with its UUID, and its attachments with it.
#[test]
#[ignore = "daily"]
fn an_older_save_loads_its_entities_attachments_back_onto_them() {
    use crate::game::load_resources;
    use crate::settings::Settings;
    use sunrise_gameplay_common::game::{Options, Progress};
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    use sunrise_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
    static MARK: AttachmentType<i32> = AttachmentType {
        namespace: "holdproof",
        name: "mark",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32, _| Ok(Some([("n".into(), Tag::Int(*n))].into())),
            decode: |c, _| match c.get_str("n") {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync_codec: None,
    };
    let mark = |n: i32| {
        Tag::compound([(
            "holdproof",
            Tag::compound([(
                "mark",
                Tag::compound([("value", Tag::compound([("n", Tag::Int(n))]))]),
            )]),
        )])
    };
    let pos = |x: f64| Tag::List([x, 70.0, 3.0].map(|v| Tag::Double(v.to_bits())).to_vec());
    let kinds = [
        ("minecraft:zombie", vec![]),
        ("minecraft:arrow", vec![("NoGravity", Tag::Byte(1))]),
        ("minecraft:experience_orb", vec![("Value", Tag::Short(7))]),
        (
            "minecraft:falling_block",
            vec![
                (
                    "BlockState",
                    Tag::compound([("Name", Tag::String("minecraft:sand".into()))]),
                ),
                ("NoGravity", Tag::Byte(1)),
                ("Time", Tag::Int(1)),
            ],
        ),
        ("minecraft:snowball", vec![("NoGravity", Tag::Byte(1))]),
    ];
    let mut tags = Vec::new();
    let mut uuids = Vec::new();
    for (i, (kind, extra)) in kinds.iter().enumerate() {
        let n = i as i32 + 1;
        let uuid = [n, 2 * n, 3 * n, 4 * n];
        uuids.push((*kind, uuid, 1000 + n));
        let mut fields: Vec<(&str, Tag)> = vec![
            ("id", Tag::String((*kind).into())),
            ("Pos", pos(1.0 + i as f64)),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            (ATTACHMENTS_KEY, mark(1000 + n)),
        ];
        fields.extend(extra.iter().cloned());
        tags.push(Tag::compound(fields));
    }
    // The level is a server's, whose attachments a mod reaches.
    game.with_turn(|game, lp| {
        game.options.dedicated = Some(Vec::new());
        lp.common.lv.world.queue_entity_nbt((0, 0), tags);
        game.spawn_loaded_entities(lp);
        let saved = game.entity_chunks(lp, &HashSet::from([(0, 0)]), false);
        let saved: Vec<&Tag> = saved.iter().flat_map(|(_, tags)| tags).collect();
        for &(kind, uuid, n) in &uuids {
            let id = live_id_with_uuid(lp, uuid)
                .unwrap_or_else(|| panic!("{kind}: loaded without its UUID"));
            let map = game.attachment_map_quiet(
                lp,
                mod_api::Holder::Entity(id),
                mod_api::AttachmentAccess::Existing,
            );
            let map = map.unwrap_or_else(|e| panic!("{kind}: not a holder: {e:?}"));
            assert_eq!(
                MARK.get(map, mod_api::Holder::Level),
                Ok(n),
                "{kind}: attachments not loaded"
            );
            let tag = saved.iter().find(|t| entity_nbt::uuid(t) == Some(uuid));
            let tag = tag.unwrap_or_else(|| panic!("{kind}: saved without its UUID"));
            assert_eq!(
                tag.get(ATTACHMENTS_KEY),
                Some(&mark(n)),
                "{kind}: attachments not saved back"
            );
            println!("{kind}: id {id}, UUID kept, attachments loaded and saved back");
        }
        // Pruning drops the attachments of an entity that left the level and keeps every
        // live one's, whatever list it lives in.
        let (_, zombie, _) = uuids[0];
        let ids: Vec<(&str, [i32; 4], u32)> = uuids
            .iter()
            .map(|&(kind, uuid, _)| (kind, uuid, live_id_with_uuid(lp, uuid).unwrap()))
            .collect();
        let zombie_ref = game.entity(lp, ids[0].2).unwrap();
        assert!(game.entity_remove(lp, zombie_ref, mod_api::RemovalReason::Discarded));
        game.native_removals_flush(lp);
        game.prune_entity_attachments(lp);
        for (kind, uuid, id) in ids {
            let kept = game.entity_attachments.contains_key(&id);
            assert_eq!(kept, uuid != zombie, "{kind}: pruned wrongly");
        }
    })
}

/// A lingering potion's cloud is an entity of its chunk: unloading the chunk writes it and
/// takes it out of the level, so loading the chunk again gives back one cloud, not two.
#[test]
#[ignore = "daily"]
fn a_lingering_cloud_leaves_with_its_chunk() {
    use crate::game::load_resources;
    use crate::settings::Settings;
    use sunrise_gameplay_common::game::{Options, Progress};
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    let cloud = Tag::compound([
        ("id", Tag::String("minecraft:area_effect_cloud".into())),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(4.5f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
                Tag::Double(4.5f64.to_bits()),
            ]),
        ),
        ("UUID", Tag::IntArray(vec![5, 6, 7, 8])),
        ("Duration", Tag::Int(600)),
        (
            "potion_contents",
            Tag::compound([("potion", Tag::String("minecraft:poison".into()))]),
        ),
    ]);
    game.with_turn(|game, lp| {
        let clouds = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                      lp: &sunrise_gameplay::game::server_side::ServerTurn| {
            lp.common
                .lv
                .bodies
                .clouds
                .iter()
                .filter(|(_, c)| c.potion.is_some())
                .count()
        };
        lp.common.lv.world.queue_entity_nbt((0, 0), vec![cloud]);
        game.spawn_loaded_entities(lp);
        assert_eq!(clouds(game, lp), 1, "the cloud loads");
        let unloaded = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
        let written: Vec<Tag> = unloaded.into_iter().flat_map(|(_, tags)| tags).collect();
        assert_eq!(written.len(), 1, "the unload writes the cloud");
        assert_eq!(clouds(game, lp), 0, "and takes it out of the level");
        lp.common.lv.world.queue_entity_nbt((0, 0), written);
        game.spawn_loaded_entities(lp);
        assert_eq!(
            clouds(game, lp),
            1,
            "loading the chunk again gives one cloud"
        );
    });
}

#[test]
fn a_lone_rider_saves_the_horse() {
    let horse = 7;
    assert_eq!(parent_vehicle_root(horse, &[], |_| None), Some(horse));
    let tag = root_vehicle_tag(MOUNT, entity("minecraft:horse"));
    assert_eq!(tag.get("Attach"), Some(&Tag::IntArray(MOUNT.to_vec())));
    let saved = tag.get("Entity").and_then(entity_nbt::kind);
    assert_eq!(saved.as_deref(), Some("minecraft:horse"));
    assert_eq!(vehicle_tree(horse, &[]), vec![horse]);
}

#[test]
fn two_players_on_one_boat_save_nothing() {
    let boat = 3;
    assert_eq!(parent_vehicle_root(boat, &[boat], |_| None), None);
    // A player on a mob in the same boat shares its tree too.
    let pig = 4;
    let of = |id| (id == pig).then_some(boat);
    assert_eq!(parent_vehicle_root(boat, &[pig], of), None);
    assert_eq!(parent_vehicle_root(boat, &[9], of), Some(boat));
}

#[test]
fn a_mob_in_a_boat_rides_under_the_boat() {
    let (boat, pig) = (3, 4);
    let of = |id| (id == pig).then_some(boat);
    assert_eq!(parent_vehicle_root(pig, &[], of), Some(boat));
    assert_eq!(vehicle_tree(boat, &[(pig, Some(boat))]), vec![boat, pig]);
    let mut tag = entity("minecraft:oak_boat");
    add_passengers(&mut tag, vec![entity("minecraft:pig")]);
    assert_eq!(passengers(&tag), ["minecraft:pig"]);
}

#[test]
fn a_cart_saves_and_takes_its_mob() {
    let (cart, zombie, chicken) = (5, 6, 8);
    // A chicken on a zombie in the cart: the cart is the root.
    let mounts = [(zombie, Some(cart)), (chicken, Some(zombie)), (9, None)];
    let of = |id| mounts.iter().find(|m| m.0 == id).and_then(|m| m.1);
    assert_eq!(parent_vehicle_root(chicken, &[], of), Some(cart));
    assert_eq!(vehicle_tree(cart, &mounts), vec![cart, zombie, chicken]);
    let mut tag = entity("minecraft:minecart");
    add_passengers(&mut tag, vec![entity("minecraft:zombie")]);
    assert_eq!(passengers(&tag), ["minecraft:zombie"]);
    // No rider leaves no empty list.
    let mut tag = entity("minecraft:minecart");
    add_passengers(&mut tag, Vec::new());
    assert!(tag.get("Passengers").is_none());
}

/// A portal arrival or a `/summon` is told as a fresh add, and the mark
/// never reaches the entity's kept or saved compound.
#[test]
fn a_fresh_add_is_told_apart_from_a_load_and_unmarked() {
    let mut loaded = Tag::Compound(Default::default());
    assert!(!take_fresh(&mut loaded));
    let mut fresh = Tag::Compound(Default::default());
    mark_fresh(&mut fresh);
    assert!(take_fresh(&mut fresh));
    assert!(!take_fresh(&mut fresh));
    assert_eq!(fresh, Tag::Compound(Default::default()));
}

/// `NeutralMob.addPersistentAngerSaveData` names the mob the anger is at,
/// also one never saved yet (a mob gets its UUID when it is first saved).
#[test]
#[ignore = "daily"]
fn anger_at_a_mob_not_saved_yet_names_it() {
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        let types = game.res.mob_types();
        let golem =
            sunrise_sim::mobs::Mob::new(types.get("minecraft:iron_golem").unwrap().clone(), 0.0);
        let zombie =
            sunrise_sim::mobs::Mob::new(types.get("minecraft:zombie").unwrap().clone(), 0.0);
        let golem_base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            golem.kind.type_key,
            [0, 0, 0, 1],
            Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let golem_key = game.admit_new_mob(
            lp,
            golem_base,
            sunrise_sim::store::cold::ColdBase::new(),
            golem,
        );
        let zombie_base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(2).unwrap(),
            zombie.kind.type_key,
            [0, 0, 0, 2],
            Vec3::new(3.0, 0.0, 0.0),
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(
            lp,
            zombie_base,
            sunrise_sim::store::cold::ColdBase::new(),
            zombie,
        );
        let golem_body = lp.common.lv.bodies.mobs.get_mut(golem_key).unwrap();
        golem_body.extra.anger = 400;
        golem_body.extra.angry_at = Some(sunrise_sim::mobs::Who::Mob(2));
        let tag = game.mob_tree_nbt(lp, golem_key);
        let Some(Tag::IntArray(named)) = tag.get("angry_at") else {
            panic!("no angry_at in {tag:?}");
        };
        assert_eq!(named.as_slice(), [0, 0, 0, 2]);
        assert_eq!(
            sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, 2),
            Some([0, 0, 0, 2])
        );
    });
}

/// `Entity.saveWithoutId` writes an experience orb's live `remainingFireTicks`
/// and `airSupply`: an orb loaded with `Fire:40s` that burned for a tick saves
/// `39s`, not the loaded `40s`, while a field it doesn't simulate
/// (`Invulnerable`) still comes from the loaded compound.
#[test]
fn an_orb_saves_its_live_fire_and_air_over_the_loaded_ones() {
    let raw =
        sunrise_core::nbt::parse_snbt("{Pos:[4.5d,100d,4.5d],Fire:40s,Air:300s,Invulnerable:1b}")
            .unwrap()
            .0;
    let position = Vec3::new(4.5, 100.0, 4.5);
    let mut orb = entity_nbt::orb_from_nbt(&raw, position);
    let mut base = sunrise_sim::store::base::EntityBase::new(
        mod_api::EntityId::new(1).unwrap(),
        mod_api::__private::entity_types::EXPERIENCE_ORB,
        [0; 4],
        position,
        sunrise_sim::store::base::DEFAULT_MAX_AIR,
    );
    (base.fire_ticks, orb.air) = (39, 299);
    let saved = with_raw_over(entity_nbt::orb_to_nbt(&orb, &base), Some(&raw), ORB_LIVE);
    assert_eq!(saved.get("Fire"), Some(&Tag::Short(39)));
    assert_eq!(saved.get("Air"), Some(&Tag::Short(299)));
    assert_eq!(saved.get("Invulnerable"), Some(&Tag::Byte(1)));
}

/// `Entity.saveWithoutId` writes the live `portalCooldown` that
/// `processPortalCooldown` counts down, in the chunk save and in `/data get`,
/// with the live `remainingFireTicks` and `airSupply` over the loaded ones
/// (an orb's `Air` is only stored: nothing ticks it). One real tick — the
/// orb's ordered tick, then the entity portal pass — turns a loaded
/// `Fire:40s` and `PortalCooldown:20` into 39 and 19, the chunk reload reads
/// them back, and `/data merge entity` reads `Fire` and `Air` into the live
/// orb while an unrelated key's merge leaves them.
#[test]
#[ignore = "daily"]
fn an_orb_saves_its_live_portal_cooldown() {
    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::persist::tests::an_orb_saves_its_live_portal_cooldown",
        "SUNRISE_ORB_PERSISTENCE_CHILD",
        &["orb"],
    ) {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                .unwrap();
            game.load_orb(
                lp,
                sunrise_core::nbt::parse_snbt(
                    "{Pos:[4.5d,100d,4.5d],Value:3s,Count:1,Fire:40s,Air:299s,PortalCooldown:20}",
                )
                .unwrap()
                .0,
                Some([9, 0, 0, 1]),
            );
            let id = sole_orb_id(lp);
            // One tick: the orb's own (ordered) tick, then Entity.handlePortal's
            // pass over the entities.
            lp.lv.chunk_ticking.tickets.update(None);
            game.tick_entities_walk(lp, true).unwrap();
            game.handle_entity_portals(lp);
            assert_eq!(sole_orb_fire_ticks(lp), 39, "one tick of Fire");
            assert_eq!(
                lp.common.lv.bodies.orbs.iter().next().unwrap().1.air,
                299,
                "the stored air does not tick"
            );
            assert_eq!(
                lp.lv.portal_states.entities.get(&id).map(|p| p.cooldown),
                Some(19),
                "the tick's portal cooldown"
            );
            // The real persistence path: the chunk save takes the orb out of the
            // level, and loading the chunk again builds it from the saved
            // compound.
            let written: Vec<Tag> = game
                .entity_chunks(lp, &HashSet::from([(0, 0)]), true)
                .into_iter()
                .flat_map(|(_, tags)| tags)
                .collect();
            assert_eq!(written.len(), 1, "the orb leaves with its chunk");
            lp.common.lv.world.queue_entity_nbt((0, 0), written);
            game.spawn_loaded_entities(lp);
            assert_eq!(sole_orb_fire_ticks(lp), 39, "the reload keeps the fire");
            assert_eq!(
                lp.common.lv.bodies.orbs.iter().next().unwrap().1.air,
                299,
                "and the air"
            );
            let orb_id = sole_orb_id(lp);
            let read = game
                .command_target_nbt(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Orb(orb_id),
                )
                .unwrap();
            assert_eq!(read.get("PortalCooldown"), Some(&Tag::Int(19)));
            assert_eq!(read.get("Fire"), Some(&Tag::Short(39)));
            assert_eq!(read.get("Air"), Some(&Tag::Short(299)));
            // `/data merge entity`: `Fire` and `Air` are read into the live orb,
            // and a merge that does not name them leaves them alone.
            game.build_registries();
            game.set_allow_commands(true);
            let sel = "00000009-0000-0000-0000-000000000001";
            assert!(
                game.run_command_quietly(
                    lp,
                    &format!("data merge entity {sel} {{Fire:40s,Air:275s}}")
                ),
                "the merge runs"
            );
            let orb = lp.common.lv.bodies.orbs.iter().next().unwrap().1;
            assert_eq!(
                (sole_orb_fire_ticks(lp), orb.air),
                (40, 275),
                "the merge reached the live orb"
            );
            assert!(
                game.run_command_quietly(
                    lp,
                    &format!("data merge entity {sel} {{Invulnerable:1b}}")
                ),
                "the unrelated merge runs"
            );
            let orb = lp.common.lv.bodies.orbs.iter().next().unwrap().1;
            assert_eq!(
                (sole_orb_fire_ticks(lp), orb.air),
                (40, 275),
                "an unrelated edit preserves the live fire and air"
            );
            let orb_id = sole_orb_id(lp);
            let read = game
                .command_target_nbt(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Orb(orb_id),
                )
                .unwrap();
            assert_eq!(read.get("Invulnerable"), Some(&Tag::Byte(1)));
            assert_eq!(read.get("Fire"), Some(&Tag::Short(40)));
            assert_eq!(read.get("Air"), Some(&Tag::Short(275)));
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
