use super::*;
use crate::game::native_entity_refs::tests::with_game;
use mod_api::{AttachmentHolder, ChunkRef, Hooks, ModEntry, ServerHost};
use std::sync::Mutex;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_level::chunk::{Chunk, ChunkExtras};
use sunrise_mod_runtime::attachments::Attachments;

fn fixture_world_dir(game: &crate::game::ServerGame<'_>) -> std::path::PathBuf {
    game.server.session.fixture_root_path()
}

fn saved() -> Attachments {
    let mut names = Compound::new();
    names.insert("mana".into(), Tag::Compound(Compound::new()));
    let mut namespaces = Compound::new();
    namespaces.insert("test".into(), Tag::Compound(names));
    Attachments::from_nbt(namespaces)
}

fn chunk_with_saved(x: i32, z: i32) -> Arc<Chunk> {
    let mut chunk = Chunk::empty(x, z);
    chunk.saved = Some(Arc::new(ChunkExtras {
        attachments: saved(),
        ..Default::default()
    }));
    Arc::new(chunk)
}

struct Loads(Arc<Mutex<Vec<String>>>);

#[mod_api::__subscriptions]
impl Hooks for Loads {
    fn level_load(&self, _: &mut dyn ServerHost, event: &mut mod_api::LevelLoadEvent<'_>) {
        self.0.lock().unwrap().push(event.dimension.to_owned());
    }
}

fn key() -> sunrise_mod_runtime::attachments::index::AttachmentKey {
    ("test".into(), "mana".into())
}

#[test]
#[ignore = "daily"]
fn a_parked_level_binds_its_own_world_under_its_own_dimension() {
    {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                game.native_level_closed(lp, Dim::Nether);
                game.server
                    .levels
                    .0
                    .home_mut(Dim::Nether)
                    .unwrap()
                    .common
                    .world
                    .attachments = saved();

                game.native_level_opened(lp, Dim::Nether);

                let nether_level = game.level(lp, Dim::Nether.id()).unwrap();
                let nether = game.attachment_indexes[&Dim::Nether].clone();
                let overworld = game.attachment_indexes[&Dim::Overworld].clone();
                let rows = nether.lock().unwrap().snapshot(&key());
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].holder, AttachmentHolder::Level(nether_level));
                assert!(overworld.lock().unwrap().snapshot(&key()).is_empty());

                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((2, 3), chunk_with_saved(2, 3));
                assert_eq!(nether.lock().unwrap().snapshot(&key()).len(), 1);
                assert_eq!(overworld.lock().unwrap().snapshot(&key()).len(), 1);

                let home = &mut game.server.levels.0.home_mut(Dim::Nether).unwrap().common;
                home.world.chunks.insert((4, 5), chunk_with_saved(4, 5));
                let rows = nether.lock().unwrap().snapshot(&key());
                assert_eq!(rows.len(), 2);
                assert!(rows.iter().any(|row| row.holder
                    == AttachmentHolder::Chunk(ChunkRef::new(nether_level, [4, 5]))));
                assert_eq!(overworld.lock().unwrap().snapshot(&key()).len(), 1);
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn opening_a_level_that_is_neither_in_place_nor_parked_announces_nothing() {
    let loads = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("watch-loads", Box::new(Loads(loads.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                assert!(game.native_lifecycle.epoch().is_some());
                assert_ne!(lp.common.lv.dim(), Dim::End);
                assert!(game.server.levels.0.home_mut(Dim::End).is_none());
                loads.lock().unwrap().clear();
                let announced = game.server.levels.0.order.clone();

                game.native_level_opened(lp, Dim::End);

                assert!(loads.lock().unwrap().is_empty());
                assert_eq!(game.server.levels.0.order, announced);
                assert!(!game.attachment_indexes.contains_key(&Dim::End));
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn every_adopted_world_lifetime_gets_a_fresh_identity_even_in_the_same_dimension() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let (dim, before) = (lp.common.lv.dim(), lp.common.lv.instance_id());

            game.adopt_level_dim(lp, dim).unwrap();

            assert_eq!(lp.common.lv.dim(), dim);
            assert_ne!(lp.common.lv.instance_id(), before);
        });
    });
}

#[test]
#[ignore = "daily"]
fn adopting_a_dimension_that_is_already_open_is_refused_before_anything_changes() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::Nether).unwrap();
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let (dim, before) = (lp.common.lv.dim(), lp.common.lv.instance_id());

            assert!(game.adopt_level_dim(lp, Dim::Nether).is_err());

            assert_eq!(lp.common.lv.dim(), dim);
            assert_eq!(lp.common.lv.instance_id(), before);
            assert!(game.server.levels.0.home_mut(Dim::Nether).is_some());
        });
    });
}

#[test]
#[ignore = "daily"]
fn adopting_a_parked_dimension_is_refused_even_without_a_held_slot() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::Nether).unwrap();
            let (dim, before) = (lp.common.lv.dim(), lp.common.lv.instance_id());
            assert_eq!(dim, Dim::Nether);
            assert!(game.server.levels.0.home_mut(Dim::Overworld).is_some());

            assert!(game.adopt_level_dim(lp, Dim::Overworld).is_err());

            assert_eq!(lp.common.lv.dim(), Dim::Nether);
            assert_eq!(lp.common.lv.instance_id(), before);
            assert!(game.server.levels.0.home_mut(Dim::Overworld).is_some());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_world_whose_dimension_is_already_parked_is_refused_before_startup_changes_anything() {
    let dir = tempfile::tempdir().unwrap();
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert!(game.server.levels.0.home_mut(Dim::Overworld).is_some());
            let (root, locked, before) = (
                fixture_world_dir(game),
                game.server.session.0.locked(),
                lp.common.lv.instance_id(),
            );
            let request = crate::game::world_loading::WorldRequest {
                owner: None,
                chunk_reports: sunrise_sim::chunk_io::PROCESS_REPORTS.clone(),
                stem_order: None,
                save_root: dir.path().to_path_buf(),
                folder: "refused".into(),
                name: Some("refused".into()),
                seed: Some(1),
                creative: false,
                create: None,
                rule_registry: game.common.level.rule_registry.clone(),
            };
            let prepared = game.prepare_world_and_rules(request).unwrap();

            let Err(error) = game.finish_open_world(lp, prepared) else {
                panic!("the parked dimension was adopted");
            };

            assert!(error.to_string().contains("already open"), "{error}");
            assert_eq!(fixture_world_dir(game), root);
            assert_eq!(game.server.session.0.locked(), locked);
            assert_eq!(lp.common.lv.instance_id(), before);
            assert!(sunrise_sim::save::SessionLock::acquire(dir.path()).is_ok());
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_world_whose_spawn_dimension_is_parked_is_refused_before_startup_publishes_anything() {
    let dir = tempfile::tempdir().unwrap();
    let sentinel = sunrise_core::LevelKey::parse("test:sentinel").unwrap();
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.set_root_dim(lp, Dim::End).unwrap();
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert!(game.server.levels.0.home_mut(Dim::End).is_some());
            Dim::set_extra(["test:sentinel"].into_iter());
            sunrise_world::level::set_sea_levels(vec![(sentinel, 77)]);
            lp.pl.adv_unlocked.push("test:marker".into());
            lp.common.pl.stats.loaded = true;
            let (root, locked, before, levels) = (
                fixture_world_dir(game),
                game.server.session.0.locked(),
                lp.common.lv.instance_id(),
                Dim::all(),
            );
            let request = crate::game::world_loading::WorldRequest {
                owner: None,
                chunk_reports: sunrise_sim::chunk_io::PROCESS_REPORTS.clone(),
                stem_order: None,
                save_root: dir.path().to_path_buf(),
                folder: "refused".into(),
                name: Some("refused".into()),
                seed: Some(1),
                creative: false,
                create: None,
                rule_registry: game.common.level.rule_registry.clone(),
            };
            let mut prepared = game.prepare_world_and_rules(request).unwrap();
            prepared.level.dimension = "test:missing".into();
            prepared.level.world_spawn_dimension = Some(Dim::End.id().into());

            let result = game.finish_open_world(lp, prepared);

            let published = (Dim::all(), sunrise_world::level::sea_level_of(sentinel));
            Dim::set_extra(std::iter::empty());
            sunrise_world::level::set_sea_levels(Vec::new());
            let Err(error) = result else {
                panic!("the parked dimension was adopted");
            };
            assert!(error.to_string().contains("already open"), "{error}");
            assert_eq!(published, (levels, 77));
            assert_eq!(fixture_world_dir(game), root);
            assert_eq!(lp.pl.adv_unlocked, ["test:marker"]);
            assert!(lp.common.pl.stats.loaded);
            assert_eq!(game.server.session.0.locked(), locked);
            assert_eq!(lp.common.lv.instance_id(), before);
            assert!(sunrise_sim::save::SessionLock::acquire(dir.path()).is_ok());
        });
    });
}

#[test]
#[ignore = "daily"]
fn replace_world_commits_fresh_identity_before_dropping_a_panicking_old_world() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("old world drop");
        }
    }
    let panic_key = sunrise_mod_runtime::attachments::CheckedAttachmentType::new(
        sunrise_mod_runtime::attachments::AttachmentType {
            namespace: "test",
            name: "replace_world_drop_panic",
            default: || PanicOnDrop,
            codec: None,
            copy_on_death: false,
            sync_codec: None,
        },
    )
    .unwrap();
    with_game(|game| {
        let before = game.with_turn(|_, lp| {
            lp.common.lv.world.attachments.unbind_index();
            panic_key
                .set(
                    &mut lp.common.lv.world.attachments,
                    sunrise_mod_runtime::attachments::Holder::Level,
                    PanicOnDrop,
                )
                .unwrap();
            lp.common.lv.instance_id()
        });
        let air = game.common.res.facts().air;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            game.with_turn(|game, lp| {
                let fresh = sunrise_gameplay_common::game::world_for_mods(air, 42);
                let old = game.adopt_world(lp, Dim::Nether, fresh).unwrap();
                drop(old);
            });
        }));
        assert_eq!(
            panic
                .expect_err("drop panicked")
                .downcast_ref::<&str>()
                .copied(),
            Some("old world drop")
        );
        game.with_turn(|_, lp| {
            assert_eq!(lp.common.lv.dim(), Dim::Nether);
            assert_ne!(lp.common.lv.instance_id(), before);
        });
    });
}

#[test]
#[ignore = "daily"]
fn read_raids_for_loads_target_dimension_raids_while_placeholder_is_active() {
    with_game(|game| {
        let dir = tempfile::tempdir().unwrap();
        let write_raids = |path: &std::path::Path, next_id: i32| {
            let mut raids = sunrise_sim::raid::Raids::default();
            raids.next_id = next_id;
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let tag = sunrise_core::nbt::Tag::compound([
                ("data", raids.to_nbt()),
                (
                    "DataVersion",
                    sunrise_core::nbt::Tag::Int(sunrise_world::DATA_VERSION),
                ),
            ]);
            sunrise_sim::save::write_dat(path, tag).unwrap();
        };

        game.with_turn(|game, lp| {
            assert_eq!(lp.common.lv.dim(), Dim::Overworld);
            game.server.session.install_fixture_root(dir.path());
            write_raids(&game.raids_path(Dim::Overworld), 11);
            write_raids(&game.raids_path(Dim::Nether), 77);
            lp.lv.raiding.loaded = None;
            game.read_raids_for(lp, Dim::Nether);
            assert_eq!(lp.lv.raiding.loaded, Some(Dim::Nether));
            assert_eq!(lp.lv.raiding.raids.next_id, 77);
        });
    });
}
