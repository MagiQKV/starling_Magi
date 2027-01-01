//! End-to-end worldgen session lifecycle tests: startup FeatureFlags, explicit world close, replacement isolation, and adoption-refusal handling.
use crate::game::native_entity_refs::tests::with_game_at;
use crate::game::world_loading::{PreparedWorld, WorldRequest};
use mod_api::{
    BlockPart, CanSurviveEvent, CanSustainPlantEvent, Hooks, LevelSide, MayPlaceOnEvent, ModEntry,
    Mods, Registrar, RegistrationContext,
};
use std::cell::Cell;
use std::sync::{Arc, Mutex, PoisonError};
use sunrise_core::position::ChunkPos;
use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;
use sunrise_gameplay_common::game::{native_worldgen_parts, native_worldgen_survive};
use sunrise_sim::save::WorldPreset;
use sunrise_sim::vanillagen::VanillaTerrain;
use sunrise_sim::world_options::{FlatSettings, WorldOptions};
use sunrise_world::native_load_context::WorldgenContext;
use sunrise_world::native_survival_hooks::{SurvivalHookMask, with_test_hooks};
use sunrise_world::native_worldgen_hooks::{
    context as worldgen_context, replace_context, with_test_feature,
};

thread_local! {
    static LAST_FEATURE_SESSION: Cell<Option<u64>> = const { Cell::new(None) };
}

fn record_feature_session(session: Option<u64>, place: &mut dyn FnMut()) {
    LAST_FEATURE_SESSION.set(session);
    native_worldgen_parts::feature(session, place);
}

struct RestoreContext(Option<Arc<WorldgenContext>>);
impl Drop for RestoreContext {
    fn drop(&mut self) {
        replace_context(self.0.take());
    }
}

struct ClearInstalledParts;
impl Drop for ClearInstalledParts {
    fn drop(&mut self) {
        let _ = sunrise_gameplay_common::game::api_values::install_parts(&[]);
    }
}

struct SessionObserver(Arc<Mutex<Vec<bool>>>);

impl SessionObserver {
    fn record(&self, level: LevelSide<'_>) {
        let LevelSide::Server(level) = level else {
            panic!("worldgen survival Part ran without a server LevelHost");
        };
        let enabled = level.enabled_features().contains("redstone_experiments");
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(enabled);
    }
}

#[mod_api::sunrise_part]
impl BlockPart for SessionObserver {
    fn can_survive(&self, level: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        self.record(level);
        None
    }
    fn can_sustain_plant(
        &self,
        level: LevelSide<'_>,
        _: &mut CanSustainPlantEvent,
    ) -> Option<bool> {
        self.record(level);
        None
    }
    fn may_place_on(&self, level: LevelSide<'_>, _: &mut MayPlaceOnEvent) -> Option<bool> {
        self.record(level);
        None
    }
}

struct SessionMod(Arc<Mutex<Vec<bool>>>);

#[mod_api::__subscriptions]
impl Hooks for SessionMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.block_part_tag(
            "minecraft:supports_vegetation",
            SessionObserver(self.0.clone()),
        );
    }
}

fn decorate_and_take(
    terrain: &VanillaTerrain,
    seen: &Mutex<Vec<bool>>,
) -> (Option<u64>, Vec<bool>) {
    seen.lock().unwrap_or_else(PoisonError::into_inner).clear();
    LAST_FEATURE_SESSION.set(None);
    with_test_hooks(native_worldgen_survive::HOOKS, || {
        with_test_feature(record_feature_session, || {
            let mut worker = terrain.new_worker();
            let mut region: Vec<_> = (0..9)
                .map(|i| {
                    let pos = ChunkPos::new(i % 3 - 1, i / 3 - 1);
                    worker.generate_proto(pos).unwrap()
                })
                .collect();
            let region: &mut [_; 9] = region.as_mut_slice().try_into().unwrap();
            worker.decorate(region).unwrap();
        });
    });
    (
        LAST_FEATURE_SESSION.get(),
        std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner)),
    )
}

fn flat_plains_options() -> WorldOptions {
    WorldOptions {
        world_type: WorldPreset::Flat,
        flat_settings: Some(FlatSettings {
            features: true,
            structure_overrides: Vec::new(),
            ..FlatSettings::default()
        }),
        structures: false,
        ..WorldOptions::default()
    }
}

fn prepare_flat_world(
    game: &mut crate::game::ServerGame<'_>,
    name: &str,
    seed: i64,
    features: &[&str],
) -> (tempfile::TempDir, PreparedWorld) {
    let options = flat_plains_options();
    let dir = tempfile::tempdir().unwrap();
    let mut request = WorldRequest::new(
        name,
        Some(name),
        Some(seed),
        false,
        Some(&options),
        game.common.level.rule_registry.clone(),
    )
    .unwrap();
    request.save_root = dir.path().to_path_buf();
    let mut prepared = game.prepare_world_and_rules(request).unwrap();
    prepared.level.enabled_features = features
        .iter()
        .map(|&flag| flag.to_owned())
        .collect::<Vec<_>>()
        .into();
    (dir, prepared)
}

#[test]
#[ignore = "daily"]
fn worldgen_session_publishes_startup_features_retires_on_close_and_isolates_next_world() {
    let _publishing = native_worldgen_parts::PUBLISHING
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _restore_context = RestoreContext(worldgen_context());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "worldgen_session_test",
        Box::new(SessionMod(seen.clone())),
    )]
    .into();
    let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);

    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::test_platform::install();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let _clear_parts = ClearInstalledParts;
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                // World 1: experimental flag enabled before any `/reload`.
                let (_save_one, prepared_one) = prepare_flat_world(
                    game,
                    "worldgen_session_1",
                    1,
                    &["minecraft:vanilla", "minecraft:redstone_experiments"],
                );
                game.native_lifecycle_open_started(lp);
                game.finish_open_world(lp, prepared_one).unwrap();

                let world1_session = game.server.worldgen_publisher.id();
                let world1_terrain = lp
                    .common
                    .lv
                    .end
                    .locator()
                    .expect("flat world with features has a VanillaTerrain locator");
                let (session_one, world1_seen) = decorate_and_take(&world1_terrain, &seen);
                assert_eq!(session_one, Some(world1_session));
                assert!(
                    !world1_seen.is_empty(),
                    "initial decoration before reload must invoke survival Parts",
                );
                assert!(
                    world1_seen.iter().all(|&enabled| enabled),
                    "initial decoration before reload must observe redstone_experiments: {world1_seen:?}",
                );

                // Retained shutdown refuses replacement and keeps World 1's publication alive.
                game.server.session.0.set_retained_shutdown(true);
                let (_save_retained, prepared_retained) = prepare_flat_world(
                    game,
                    "worldgen_session_retained",
                    10,
                    &["minecraft:vanilla"],
                );
                assert!(
                    game.finish_open_world(lp, prepared_retained).is_err(),
                    "retained shutdown must refuse world replacement",
                );
                assert!(
                    game.server.session.0.root().is_ok(),
                    "retained shutdown keeps the previous world bundle installed",
                );
                assert_eq!(game.server.worldgen_publisher.id(), world1_session);
                assert!(
                    native_worldgen_parts::index().is_some(),
                    "retained shutdown must preserve the active worldgen publication",
                );
                assert_ne!(
                    (native_worldgen_survive::HOOKS.listened)(),
                    SurvivalHookMask::NONE,
                );
                let (retained_session, retained_seen) = decorate_and_take(&world1_terrain, &seen);
                assert_eq!(retained_session, Some(world1_session));
                assert!(
                    !retained_seen.is_empty() && retained_seen.iter().all(|&enabled| enabled),
                    "World 1 terrain must still observe World 1 Parts after retained-shutdown refusal: {retained_seen:?}",
                );
                game.server.session.0.set_retained_shutdown(false);

                // Direct replacement while World 1's parked level stays in `levels` must not rebind it.
                let (_, parked_world1) = game
                    .server
                    .levels
                    .0
                    .iter_home_mut()
                    .next()
                    .expect("World 1 opened parked levels");
                parked_world1
                    .common
                    .end
                    .set_locator(Some(world1_terrain.clone()));

                let (_save_two, prepared_two) = prepare_flat_world(
                    game,
                    "worldgen_session_2",
                    2,
                    &["minecraft:vanilla"],
                );
                game.finish_open_world(lp, prepared_two).unwrap();

                let world2_session = game.server.worldgen_publisher.id();
                assert_ne!(world2_session, world1_session);
                let world2_terrain = lp
                    .common
                    .lv
                    .end
                    .locator()
                    .expect("second flat world has a VanillaTerrain locator");
                assert!(
                    !Arc::ptr_eq(&world1_terrain, &world2_terrain),
                    "second world must have a distinct terrain instance",
                );
                let (stale_session, stale_seen) = decorate_and_take(&world1_terrain, &seen);
                assert_eq!(
                    stale_session,
                    Some(world1_session),
                    "parked World 1 locator must retain World 1's session ID across replacement",
                );
                assert!(
                    stale_seen.is_empty(),
                    "parked World 1 terrain must stay isolated from World 2's publication: {stale_seen:?}",
                );
                let (session_two, world2_seen) = decorate_and_take(&world2_terrain, &seen);
                assert_eq!(session_two, Some(world2_session));
                assert!(
                    !world2_seen.is_empty(),
                    "World 2 decoration must invoke survival Parts",
                );
                assert!(
                    world2_seen.iter().all(|&enabled| !enabled),
                    "World 2 must observe redstone_experiments=false: {world2_seen:?}",
                );

                // `/reload` (`install_world_tables`) must not rebind parked terrain generators either.
                let (_, parked_reload) = game
                    .server
                    .levels
                    .0
                    .iter_home_mut()
                    .next()
                    .expect("World 2 opened parked levels");
                parked_reload
                    .common
                    .end
                    .set_locator(Some(world1_terrain.clone()));
                game.reload_datapacks(lp, true, &["minecraft:vanilla".to_owned()])
                    .unwrap();
                let (reload_stale_session, reload_stale_seen) =
                    decorate_and_take(&world1_terrain, &seen);
                assert_eq!(reload_stale_session, Some(world1_session));
                assert!(
                    reload_stale_seen.is_empty(),
                    "reload must not rebind parked World 1 terrain to World 2: {reload_stale_seen:?}",
                );
                let (reload_session_two, reload_world2_seen) =
                    decorate_and_take(&world2_terrain, &seen);
                assert_eq!(reload_session_two, Some(world2_session));
                assert!(
                    !reload_world2_seen.is_empty()
                        && reload_world2_seen.iter().all(|&enabled| !enabled),
                    "World 2 terrain must keep firing World 2 Parts after reload: {reload_world2_seen:?}",
                );

                // Explicit close retires publication while `ServerGame` stays alive.
                game.finish_close_world_server().unwrap();
                assert!(
                    native_worldgen_parts::index().is_none(),
                    "closing the world must retire its worldgen publication while ServerGame stays alive",
                );
                assert_eq!(
                    (native_worldgen_survive::HOOKS.listened)(),
                    SurvivalHookMask::NONE
                );
                let (closed_session, closed_seen) = decorate_and_take(&world2_terrain, &seen);
                assert_eq!(closed_session, Some(world2_session));
                assert!(
                    closed_seen.is_empty(),
                    "stale World 2 terrain must not invoke survival Parts after explicit close: {closed_seen:?}",
                );

                // Quarantined bundle retirement failure closes the session and retires the publisher.
                assert!(game.server_lifecycle_world_closed(lp).is_empty());
                let (_save_three, prepared_three) = prepare_flat_world(
                    game,
                    "worldgen_session_3",
                    3,
                    &["minecraft:vanilla", "minecraft:redstone_experiments"],
                );
                game.native_lifecycle_open_started(lp);
                game.finish_open_world(lp, prepared_three).unwrap();

                let world3_session = game.server.worldgen_publisher.id();
                let world3_terrain = lp
                    .common
                    .lv
                    .end
                    .locator()
                    .expect("third flat world has a VanillaTerrain locator");
                let (session_three, world3_seen) = decorate_and_take(&world3_terrain, &seen);
                assert_eq!(session_three, Some(world3_session));
                assert!(
                    !world3_seen.is_empty() && world3_seen.iter().all(|&enabled| enabled),
                    "World 3 must publish redstone_experiments before retirement failure: {world3_seen:?}",
                );

                lp.lv
                    .save
                    .0
                    .inject_retire_error_for_test(std::io::Error::other("disk gone"));
                let (_save_four, prepared_four) = prepare_flat_world(
                    game,
                    "worldgen_session_4",
                    4,
                    &["minecraft:vanilla"],
                );
                let err = game
                    .finish_open_world(lp, prepared_four)
                    .err()
                    .expect("quarantined retirement failure must refuse replacement");
                assert!(err.to_string().contains("disk gone"), "{err}");
                assert!(
                    game.server.session.0.root().is_err(),
                    "quarantined retirement leaves no active session bundle",
                );
                assert_ne!(
                    game.server.worldgen_publisher.id(),
                    world3_session,
                    "quarantined retirement must rotate the worldgen publisher",
                );
                assert!(
                    native_worldgen_parts::index().is_none(),
                    "quarantined retirement must retire the worldgen publication",
                );
                assert_eq!(
                    (native_worldgen_survive::HOOKS.listened)(),
                    SurvivalHookMask::NONE,
                );
                let (quarantined_session, quarantined_seen) =
                    decorate_and_take(&world3_terrain, &seen);
                assert_eq!(quarantined_session, Some(world3_session));
                assert!(
                    quarantined_seen.is_empty(),
                    "World 3 terrain must not fire survival Parts after quarantined retirement: {quarantined_seen:?}",
                );
            });
        });
    });
}
