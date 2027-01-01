//! A real decoration through the installed Parts while the server publishes another generation between every two questions.
use super::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;
use sunrise_core::position::ChunkPos;
use sunrise_world::native_worldgen_hooks::with_test_feature;
use sunrise_world::worldgen::generator::{GeneratorData, OverworldGenerator};

const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// The outermost features entered on this thread, and how deep it is in one.
#[derive(Clone, Copy)]
struct Scope {
    feature: u32,
    depth: u32,
}
thread_local! {
    static SCOPE: Cell<Scope> = const { Cell::new(Scope { feature: 0, depth: 0 }) };
}
fn forward_feature(session: Option<u64>, place: &mut dyn FnMut()) {
    native_worldgen_parts::feature(session, place);
}
fn counted_feature(session: Option<u64>, place: &mut dyn FnMut()) {
    let Scope { feature, depth } = SCOPE.get();
    SCOPE.set(Scope {
        feature: feature + u32::from(depth == 0),
        depth: depth + 1,
    });
    forward_feature(session, place);
    let Scope { feature, depth } = SCOPE.get();
    SCOPE.set(Scope {
        feature,
        depth: depth - 1,
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    WorkerReady,
    SwapRequested,
    Swapped,
}

struct HandshakeState {
    phase: Phase,
    done: bool,
}

struct ReloadHandshake {
    state: Mutex<HandshakeState>,
    changed: Condvar,
}

impl ReloadHandshake {
    fn new() -> Self {
        Self {
            state: Mutex::new(HandshakeState {
                phase: Phase::WorkerReady,
                done: false,
            }),
            changed: Condvar::new(),
        }
    }
    fn worker_swap(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.done {
            return false;
        }
        state.phase = Phase::SwapRequested;
        self.changed.notify_all();
        let (mut state, timed_out) = self
            .changed
            .wait_timeout_while(state, WAIT_TIMEOUT, |s| {
                !s.done && s.phase != Phase::Swapped
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(
            !timed_out.timed_out() || state.done || state.phase == Phase::Swapped,
            "reload handshake timed out waiting for publisher swap"
        );
        if state.done {
            return false;
        }
        state.phase = Phase::WorkerReady;
        self.changed.notify_all();
        true
    }
    fn wait_swap_request(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, timed_out) = self
            .changed
            .wait_timeout_while(state, WAIT_TIMEOUT, |s| {
                !s.done && s.phase != Phase::SwapRequested
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(
            !timed_out.timed_out() || state.done || state.phase == Phase::SwapRequested,
            "reload handshake timed out waiting for worker question"
        );
        !state.done
    }
    fn finish_swap(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.done {
            state.phase = Phase::Swapped;
            self.changed.notify_all();
        }
    }
    fn finish(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.done = true;
        self.changed.notify_all();
    }
}

struct Finish<'a>(&'a ReloadHandshake);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

struct Observation {
    feature: Option<u32>,
    part_gen: u8,
    answer: bool,
    tagged: bool,
    flagged: bool,
}

struct ReloadState {
    handshake: ReloadHandshake,
    seen: Mutex<Vec<Observation>>,
}

impl ReloadState {
    fn new() -> Self {
        Self {
            handshake: ReloadHandshake::new(),
            seen: Mutex::new(Vec::new()),
        }
    }
    fn observe(&self, level: LevelSide<'_>, part_gen: u8, answer: bool) {
        if !self.handshake.worker_swap() {
            return;
        }
        let level = server(level);
        let tag = Identifier::parse("test:second").unwrap();
        let tag = level.tags().key(&tag).unwrap();
        let dirt = level.block_state_id("minecraft:dirt").unwrap().block();
        let tagged = level.tags().block_in_tag(dirt, tag.typed()).unwrap();
        let flagged = level.enabled_features().contains("redstone_experiments");
        let Scope { feature, depth } = SCOPE.get();
        let feature = (depth > 0).then_some(feature);
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Observation {
                feature,
                part_gen,
                answer,
                tagged,
                flagged,
            });
    }
}

struct GenZero(Arc<ReloadState>);
#[mod_api::sunrise_part]
impl BlockPart for GenZero {
    fn can_survive(&self, level: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        self.0.observe(level, 0, true);
        Some(true)
    }
    fn can_sustain_plant(
        &self,
        level: LevelSide<'_>,
        _: &mut CanSustainPlantEvent,
    ) -> Option<bool> {
        self.0.observe(level, 0, true);
        Some(true)
    }
    fn may_place_on(&self, level: LevelSide<'_>, _: &mut MayPlaceOnEvent) -> Option<bool> {
        self.0.observe(level, 0, true);
        Some(true)
    }
}
struct GenOne(Arc<ReloadState>);
#[mod_api::sunrise_part]
impl BlockPart for GenOne {
    fn can_survive(&self, level: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        self.0.observe(level, 1, false);
        Some(false)
    }
    fn can_sustain_plant(
        &self,
        level: LevelSide<'_>,
        _: &mut CanSustainPlantEvent,
    ) -> Option<bool> {
        self.0.observe(level, 1, false);
        Some(false)
    }
    fn may_place_on(&self, level: LevelSide<'_>, _: &mut MayPlaceOnEvent) -> Option<bool> {
        self.0.observe(level, 1, false);
        Some(false)
    }
}
struct Meadow(Arc<ReloadState>);
#[mod_api::__subscriptions]
impl Hooks for Meadow {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.block_part_tag("test:gen_zero", GenZero(self.0.clone()));
        r.block_part_tag("test:gen_one", GenOne(self.0.clone()));
    }
}

struct CountingPart(Arc<AtomicUsize>);
#[mod_api::sunrise_part]
impl BlockPart for CountingPart {
    fn can_survive(&self, _: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn can_sustain_plant(&self, _: LevelSide<'_>, _: &mut CanSustainPlantEvent) -> Option<bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn may_place_on(&self, _: LevelSide<'_>, _: &mut MayPlaceOnEvent) -> Option<bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
}
struct CountingMod(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl Hooks for CountingMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.block_part_tag("test:observed", CountingPart(self.0.clone()));
    }
}

const OBSERVED: [&str; 12] = [
    "minecraft:grass_block",
    "minecraft:dirt",
    "minecraft:short_grass",
    "minecraft:tall_grass",
    "minecraft:fern",
    "minecraft:large_fern",
    "minecraft:dandelion",
    "minecraft:poppy",
    "minecraft:sugar_cane",
    "minecraft:seagrass",
    "minecraft:brown_mushroom",
    "minecraft:red_mushroom",
];

fn tag_map(entries: &[(&str, &[&str])]) -> HashMap<String, HashSet<String>> {
    entries
        .iter()
        .map(|(tag, blocks)| {
            let blocks = blocks.iter().map(|b| (*b).to_owned()).collect();
            ((*tag).to_owned(), blocks)
        })
        .collect()
}

fn decorate_with(generator: OverworldGenerator, feature: fn(Option<u64>, &mut dyn FnMut())) {
    let mut worker = generator.worker();
    let mut region: Vec<_> = (0..9)
        .map(|i| {
            let pos = ChunkPos::new(i % 3 - 1, i / 3 - 1);
            worker.generate_proto(pos).unwrap()
        })
        .collect();
    let region: &mut [_; 9] = region.as_mut_slice().try_into().unwrap();
    sunrise_world::native_survival_hooks::with_test_hooks(HOOKS, || {
        with_test_feature(feature, || worker.decorate(region).unwrap())
    });
}

#[test]
#[ignore = "daily"]
fn every_feature_of_a_decoration_reads_one_generation_while_the_server_reloads() {
    let _publishing = publishing();
    let state = Arc::new(ReloadState::new());
    let mods: Mods = vec![ModEntry::new("meadow", Box::new(Meadow(state.clone())))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        install_parts(&mods).unwrap();
        let root =
            crate::prepared_test_root::prepared_root(&[&["facts.json", "block-behaviours.json"]]);
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            sunrise_world::level::data::load_registry(&root).unwrap(),
        ));
        resolve_block_definitions(registry).unwrap();
        let parts_0 = mod_api::__private::prepare_parts(
            &tag_map(&[("test:gen_zero", &OBSERVED)]),
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|id| registry.default_state(id).is_some(),
                item: &|_| false,
            },
        )
        .unwrap();
        let parts_1 = mod_api::__private::prepare_parts(
            &tag_map(&[("test:gen_one", &OBSERVED)]),
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|id| registry.default_state(id).is_some(),
                item: &|_| false,
            },
        )
        .unwrap();
        let load = LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(
                BTreeMap::new(),
                std::env::temp_dir().join("sunrise-survive-reload"),
            )),
            [],
        );
        sunrise_world::native_worldgen_hooks::publish_context(Arc::new(load.worldgen_context([])));
        let index = block_state::current().unwrap();
        let publisher = Publisher::default();
        let generations: [(Option<&mod_api::Parts>, _, &[&str]); 2] = [
            (parts_0.as_ref(), tag_map(&[]), &["minecraft:vanilla"]),
            (
                parts_1.as_ref(),
                tag_map(&[("test:second", &["minecraft:dirt"])]),
                &["minecraft:vanilla", "minecraft:redstone_experiments"],
            ),
        ];
        let publish = |second: bool| {
            let (parts, tags, features) = &generations[usize::from(second)];
            native_worldgen_parts::publish(
                &publisher,
                *parts,
                &index,
                registry,
                Some(Arc::new(native_worldgen_parts::BlockTagTables::from_map(
                    tags,
                ))),
                features.iter().map(|f| (*f).to_owned()).collect(),
            );
        };
        publish(false);
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let generator = OverworldGenerator::without_structures(data, 0)
            .unwrap()
            .with_worldgen_session(publisher.id());

        std::thread::scope(|scope| {
            let handshake = &state.handshake;
            scope.spawn(|| {
                let _finish = Finish(handshake);
                let mut second = false;
                while handshake.wait_swap_request() {
                    second = !second;
                    publish(second);
                    handshake.finish_swap();
                }
            });
            let _finish = Finish(handshake);
            decorate_with(generator, counted_feature);
        });
    });

    let seen = state.seen.lock().unwrap_or_else(PoisonError::into_inner);
    let mut features = BTreeMap::new();
    let mut repeated = 0;
    for obs in seen.iter() {
        let feature = obs
            .feature
            .expect("every question is asked inside a feature");
        let expected_second = obs.part_gen == 1;
        let expected_answer = obs.part_gen == 0;
        assert_eq!(
            obs.answer, expected_answer,
            "unexpected survival answer for gen {}",
            obs.part_gen
        );
        assert_eq!(
            obs.tagged, expected_second,
            "part gen {} saw mismatched tags",
            obs.part_gen
        );
        assert_eq!(
            obs.flagged, expected_second,
            "part gen {} saw mismatched flags",
            obs.part_gen
        );
        if let Some(first) = features.insert(feature, obs.part_gen) {
            assert_eq!(first, obs.part_gen, "feature {feature} mixed generations");
            repeated += 1;
        }
    }
    assert!(repeated > 0, "no feature asked twice");
    assert!(
        features.values().any(|&part_gen| part_gen == 0),
        "gen 0 was never observed"
    );
    assert!(
        features.values().any(|&part_gen| part_gen == 1),
        "gen 1 was never observed"
    );
}

#[test]
#[ignore = "daily"]
fn unbound_and_retired_sessions_trigger_no_survival_parts() {
    let _publishing = publishing();
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: Mods = vec![ModEntry::new(
        "counter",
        Box::new(CountingMod(calls.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        install_parts(&mods).unwrap();
        let root =
            crate::prepared_test_root::prepared_root(&[&["facts.json", "block-behaviours.json"]]);
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            sunrise_world::level::data::load_registry(&root).unwrap(),
        ));
        resolve_block_definitions(registry).unwrap();
        let parts = mod_api::__private::prepare_parts(
            &tag_map(&[("test:observed", &OBSERVED)]),
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|id| registry.default_state(id).is_some(),
                item: &|_| false,
            },
        )
        .unwrap();
        let load = LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(
                BTreeMap::new(),
                std::env::temp_dir().join("sunrise-survive-reload-isolation"),
            )),
            [],
        );
        sunrise_world::native_worldgen_hooks::publish_context(Arc::new(load.worldgen_context([])));
        let index = block_state::current().unwrap();
        let tags = Arc::new(native_worldgen_parts::BlockTagTables::from_map(&tag_map(
            &[],
        )));
        let features: Arc<[String]> = Arc::from(["minecraft:vanilla".to_owned()]);
        let retired = Publisher::default();
        native_worldgen_parts::publish(
            &retired,
            parts.as_ref(),
            &index,
            registry,
            Some(tags.clone()),
            features.clone(),
        );
        retired.retire();
        let active = Publisher::default();
        native_worldgen_parts::publish(
            &active,
            parts.as_ref(),
            &index,
            registry,
            Some(tags),
            features,
        );
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();

        // Unbound generator (session == 0) must not invoke active survival Parts.
        decorate_with(
            OverworldGenerator::without_structures(data.clone(), 0).unwrap(),
            forward_feature,
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "unbound session called survival Part"
        );

        // Generator bound to a retired publisher must not invoke active survival Parts.
        decorate_with(
            OverworldGenerator::without_structures(data.clone(), 0)
                .unwrap()
                .with_worldgen_session(retired.id()),
            forward_feature,
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "retired session called survival Part"
        );

        // Positive control: generator bound to the active publisher does invoke survival Parts.
        decorate_with(
            OverworldGenerator::without_structures(data, 0)
                .unwrap()
                .with_worldgen_session(active.id()),
            forward_feature,
        );
        assert!(
            calls.load(Ordering::SeqCst) > 0,
            "active session did not call survival Part"
        );
    });
}
