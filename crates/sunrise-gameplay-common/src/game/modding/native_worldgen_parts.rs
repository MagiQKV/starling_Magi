//! Server worldgen tables published atomically at world open and `/reload`, owned by the publishing world until it closes.
use super::api_values::block_state::Index;
use mod_api::__private::game::PartsLookup;
use mod_api::HookId;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::identifier::validate as validate_identifier;
use sunrise_level::api_context::WorldgenReader;
use sunrise_world::native_load_context::WorldgenContext;
use sunrise_world::native_survival_hooks::SurvivalHookMask;
use sunrise_world::registry::BlockRegistry;

/// Pre-indexed block tags (`namespace:path` and default-namespace `path`) so lookups never allocate.
pub struct BlockTagTables {
    qualified: FxHashMap<Box<str>, Arc<FxHashSet<String>>>, // LOOKUP
    minecraft_paths: FxHashMap<Box<str>, Arc<FxHashSet<String>>>, // LOOKUP
}

impl BlockTagTables {
    /// Build borrowed lookup maps for qualified and `minecraft:` default-namespace tag reads.
    pub(crate) fn from_map<'a, M, S>(tags: M) -> Self
    where
        M: IntoIterator<Item = (&'a String, S)>,
        M::IntoIter: ExactSizeIterator,
        S: IntoIterator<Item = &'a String>,
    {
        let tags = tags.into_iter();
        let mut qualified = FxHashMap::with_capacity_and_hasher(tags.len(), Default::default()); // LOOKUP
        let mut minecraft_paths = FxHashMap::default(); // LOOKUP
        for (tag, members) in tags {
            // LOOKUP
            let members = Arc::new(members.into_iter().cloned().collect::<FxHashSet<_>>()); // ORDER-FREE: collected into a set
            if let Some(path) = tag.strip_prefix("minecraft:") {
                minecraft_paths.insert(path.into(), Arc::clone(&members));
            }
            qualified.insert(tag.as_str().into(), members);
        }
        Self {
            qualified,
            minecraft_paths,
        }
    }

    pub(in crate::game) fn contains(&self, block_id: &str, tag: &str) -> bool {
        let (namespace, path) = match tag.split_once(':') {
            Some((ns, path)) => (ns, path),
            None => ("", tag),
        };
        if path.is_empty() || validate_identifier(tag).is_err() {
            return false;
        }
        let table = if namespace.is_empty() {
            self.minecraft_paths.get(path)
        } else {
            self.qualified.get(tag)
        };
        table.is_some_and(|members| members.contains(block_id))
    }
}

/// One coherent server worldgen generation: index, registry, block tags, context, feature flags and survival listeners.
pub struct Published {
    owner: u64,
    pub index: Arc<Index>,
    pub registry: &'static BlockRegistry,
    pub block_tags: Option<Arc<BlockTagTables>>,
    pub context: Option<Arc<WorldgenContext>>,
    /// The world's effective feature flags.
    pub features: mod_api::FeatureFlags,
    survival: SurvivalHookMask,
    parts: Option<Arc<mod_api::Parts>>,
}

impl Published {
    /// Which survival hooks at least one Part of this generation answers.
    pub(in crate::game) fn survival_mask(&self) -> SurvivalHookMask {
        self.survival
    }

    /// Whether a Part of this generation answers `hook`, one of the survival hooks.
    pub(in crate::game) fn survival_listens(&self, hook: HookId) -> bool {
        let flag = match hook {
            HookId::CanSurvive => SurvivalHookMask::CAN_SURVIVE,
            HookId::CanSustainPlant => SurvivalHookMask::CAN_SUSTAIN_PLANT,
            HookId::MayPlaceOn => SurvivalHookMask::MAY_PLACE_ON,
            _ => return false,
        };
        self.survival.contains(flag)
    }
}

fn parts_survival_mask(parts: Option<&mod_api::Parts>) -> SurvivalHookMask {
    let Some(parts) = parts else {
        return SurvivalHookMask::NONE;
    };
    let mut mask = SurvivalHookMask::NONE;
    if parts.for_hook(HookId::CanSurvive).is_some() {
        mask = mask.union(SurvivalHookMask::CAN_SURVIVE);
    }
    if parts.for_hook(HookId::CanSustainPlant).is_some() {
        mask = mask.union(SurvivalHookMask::CAN_SUSTAIN_PLANT);
    }
    if parts.for_hook(HookId::MayPlaceOn).is_some() {
        mask = mask.union(SurvivalHookMask::MAY_PLACE_ON);
    }
    mask
}

/// A world's ownership of the published tables; dropping or retiring it removes its publication.
pub struct Publisher(u64);

impl Default for Publisher {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Publisher {
    /// Non-zero session identifier binding this world's published tables to its worldgen workers.
    pub fn id(&self) -> u64 {
        self.0
    }

    /// Remove this world's published entry and sync the fallback process-wide Parts to the latest remaining world.
    pub fn retire(&self) {
        let mut entries = PUBLISHED.write().unwrap_or_else(PoisonError::into_inner);
        let before = entries.len();
        entries.retain(|published| published.owner != self.0);
        if entries.len() != before {
            let latest = entries.last().and_then(|p| p.parts.clone());
            mod_api::__private::publish_worldgen_parts(latest);
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.retire();
    }
}

static PUBLISHED: RwLock<Vec<Arc<Published>>> = RwLock::new(Vec::new());

thread_local! {
    /// Pinned server worldgen generation for the feature currently running on this thread.
    static FEATURE_SNAPSHOT: RefCell<Option<Arc<Published>>> = const { RefCell::new(None) };
    /// Whether this thread is inside a feature scope whose reads stay pinned to one generation.
    static IN_FEATURE: Cell<bool> = const { Cell::new(false) };
    /// Session ID pinned by the active feature scope, if any.
    static FEATURE_SESSION: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Held by each test that publishes: the published tables are process-wide.
#[cfg(any(test, feature = "test-support"))]
pub static PUBLISHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A test's hold on the published tables: restores the previous publication and context on drop.
#[cfg(test)]
pub(in crate::game) struct TestPublication {
    previous: Vec<Arc<Published>>,
    previous_context: Option<Arc<WorldgenContext>>,
    _publishing: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
pub(in crate::game) fn publishing() -> TestPublication {
    let publishing = PUBLISHING.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = {
        let mut entries = PUBLISHED.write().unwrap_or_else(PoisonError::into_inner);
        mod_api::__private::publish_worldgen_parts(None);
        std::mem::take(&mut *entries)
    };
    let previous_context = sunrise_world::native_worldgen_hooks::context();
    TestPublication {
        previous,
        previous_context,
        _publishing: publishing,
    }
}

#[cfg(test)]
impl Drop for TestPublication {
    fn drop(&mut self) {
        let mut entries = PUBLISHED.write().unwrap_or_else(PoisonError::into_inner);
        let parts = self.previous.last().and_then(|p| p.parts.clone());
        mod_api::__private::publish_worldgen_parts(parts);
        *entries = std::mem::take(&mut self.previous);
        drop(entries);
        sunrise_world::native_worldgen_hooks::replace_context(self.previous_context.take());
    }
}

/// Publish `publisher`'s world as one coherent worldgen generation.
pub(in crate::game) fn publish(
    publisher: &Publisher,
    parts: Option<&mod_api::Parts>,
    index: &Arc<Index>,
    registry: &'static BlockRegistry,
    block_tags: Option<Arc<BlockTagTables>>,
    features: Arc<[String]>,
) {
    let parts_arc = parts.cloned().map(Arc::new);
    let next = Arc::new(Published {
        owner: publisher.0,
        index: index.clone(),
        registry,
        block_tags,
        context: sunrise_world::native_worldgen_hooks::context(),
        features: mod_api::FeatureFlags::new(features),
        survival: parts_survival_mask(parts),
        parts: parts_arc.clone(),
    });
    let mut entries = PUBLISHED.write().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|published| published.owner != publisher.0);
    entries.push(next);
    mod_api::__private::publish_worldgen_parts(parts_arc);
}

/// The block-state index of the active worldgen generation (pinned inside a feature, latest outside).
pub fn index() -> Option<Arc<Index>> {
    current_published().map(|p| p.index.clone())
}

/// The active worldgen generation (pinned inside a feature, latest outside).
pub(in crate::game) fn current_published() -> Option<Arc<Published>> {
    if IN_FEATURE.get() {
        return FEATURE_SNAPSHOT.with_borrow(Clone::clone);
    }
    PUBLISHED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .last()
        .cloned()
}

/// Which survival hooks at least one Part of the active generation answers.
pub(in crate::game) fn survival_mask() -> SurvivalHookMask {
    current_published().map_or(SurvivalHookMask::NONE, |p| p.survival_mask())
}

/// Runs `f` with the active worldgen generation as a `WorldgenHost` (pinned inside a feature, latest outside).
pub(in crate::game) fn with_host<R>(
    f: impl FnOnce(&mod_api::OwningWorldgen<'_>) -> R,
) -> Option<R> {
    let published = current_published();
    if IN_FEATURE.get() && published.is_none() {
        return None;
    }
    let context = published
        .as_ref()
        .and_then(|p| p.context.clone())
        .or_else(sunrise_world::native_worldgen_hooks::context)?;
    let reader = WorldgenReader(&context);
    let state_with_property = |state: mod_api::BlockState, key: &str, value: &str| {
        let published = published.as_ref()?;
        let engine = published.index.to_engine(state).ok()?;
        let set = super::native_hooks::with_property(published.registry, engine, key, value)?;
        published.index.to_api(set).ok()
    };
    let state_property = |state: mod_api::BlockState, key: &str| {
        let published = published.as_ref()?;
        let engine = published.index.to_engine(state).ok()?;
        published
            .registry
            .state(engine)?
            .properties
            .get(key)
            .map(|v| v.to_string())
    };
    let block_in_tag = |block: mod_api::BlockKey, tag: &str| {
        let published = published.as_ref()?;
        let tags = published.block_tags.as_ref()?;
        let block_id = published.index.block_name(published.registry, block)?;
        Some(tags.contains(block_id, tag))
    };
    Some(f(&mod_api::OwningWorldgen::new(
        &reader,
        &state_with_property,
        &state_property,
        &block_in_tag,
    )))
}

/// Runs one feature pinned to `session`'s worldgen generation, or the latest published generation when `session` is None.
pub fn in_feature_for<T>(session: Option<u64>, f: impl FnOnce() -> T) -> T {
    if IN_FEATURE.get() && (session.is_none() || FEATURE_SESSION.get() == session) {
        return f();
    }
    let snap = {
        let entries = PUBLISHED.read().unwrap_or_else(PoisonError::into_inner);
        match session {
            Some(0) => None,
            Some(id) => entries.iter().rev().find(|p| p.owner == id).cloned(),
            None => entries.last().cloned(),
        }
    };
    struct Leave {
        in_feature: bool,
        session: Option<u64>,
        snapshot: Option<Arc<Published>>,
    }
    impl Drop for Leave {
        fn drop(&mut self) {
            IN_FEATURE.set(self.in_feature);
            FEATURE_SESSION.set(self.session);
            let replaced = FEATURE_SNAPSHOT
                .with_borrow_mut(|slot| std::mem::replace(slot, self.snapshot.take()));
            drop(replaced);
        }
    }
    let parts = snap.as_ref().and_then(|p| p.parts.clone());
    let next_session = session.or_else(|| snap.as_ref().map(|p| p.owner));
    let in_feature = IN_FEATURE.replace(true);
    let prev_session = FEATURE_SESSION.replace(next_session);
    let prev_snapshot = FEATURE_SNAPSHOT.with_borrow_mut(|slot| std::mem::replace(slot, snap));
    let _leave = Leave {
        in_feature,
        session: prev_session,
        snapshot: prev_snapshot,
    };
    mod_api::__private::worldgen_feature_with(parts, f)
}

/// Runs one feature pinned to a single coherent worldgen generation (Parts, index, block tags, and context).
pub fn in_feature<T>(f: impl FnOnce() -> T) -> T {
    in_feature_for(None, f)
}

/// The engine's feature callback: one feature's Part lookups and `WorldgenHost` reads stay pinned to one generation.
pub fn feature(session: Option<u64>, place: &mut dyn FnMut()) {
    in_feature_for(session, place);
}

/// Test helper reading `WorldgenHost::block_in_tag` from the currently published server worldgen generation.
#[cfg(any(test, feature = "test-support"))]
pub fn block_in_tag_for_test(block: mod_api::BlockKey, tag: &str) -> Option<bool> {
    use mod_api::WorldgenHost;
    with_host(|host| host.block_in_tag(block, tag))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::api_values::block_state;
    use mod_api::{BlockKey, WorldgenHost};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use sunrise_items::items::{Items, TagRegistry};
    use sunrise_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};

    const FACTS: &str = r#"{"defaults":{"minecraft:air":0,"minecraft:dirt":1,"minecraft:stone":2,"example:mossy_soil":3},"states":[["a",true,false,"","minecraft:air"],["s",false,false,"","minecraft:dirt"],["s",false,false,"","minecraft:stone"],["s",false,false,"","example:mossy_soil"]]}"#;

    fn test_registry() -> &'static BlockRegistry {
        static REGISTRY: std::sync::OnceLock<BlockRegistry> = std::sync::OnceLock::new();
        REGISTRY.get_or_init(|| BlockRegistry::from_facts_json(FACTS.as_bytes()).unwrap())
    }

    fn publish_context() {
        let root = std::env::temp_dir().join("sunrise-worldgen-block-in-tag-tests");
        let load = LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(BTreeMap::new(), root)),
            [],
        );
        sunrise_world::native_worldgen_hooks::publish_context(Arc::new(load.worldgen_context([])));
    }

    fn tag_tables(entries: &[(&str, &[&str])]) -> Arc<BlockTagTables> {
        let map: HashMap<String, HashSet<String>> = entries
            .iter()
            .map(|(tag, members)| {
                (
                    (*tag).to_owned(),
                    members.iter().map(|m| (*m).to_owned()).collect(),
                )
            })
            .collect();
        Arc::new(BlockTagTables::from_map(&map))
    }

    #[test]
    fn worldgen_host_block_in_tag_reads_merged_tags_on_workers_and_follows_reload() {
        let _publishing = publishing();
        let publisher = Publisher::default();
        let publish = |parts: Option<&mod_api::Parts>, index: &Arc<Index>, registry, tags| {
            publish(&publisher, parts, index, registry, tags, Arc::from([]));
        };
        let registry = test_registry();

        // Capture a stale BlockKey whose slot does not exist after the table is replaced.
        struct StaleKey(Arc<std::sync::OnceLock<BlockKey>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for StaleKey {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                for n in 0..8 {
                    let key = r.block_key(&format!("example:stale_{n}"));
                    if n == 7 {
                        let _ = self.0.set(key);
                    }
                }
            }
        }
        let stale_slot = Arc::new(std::sync::OnceLock::new());
        crate::game::api_values::install_parts(&[mod_api::ModEntry::new(
            "stale",
            Box::new(StaleKey(stale_slot.clone())),
        )])
        .unwrap();
        let unresolved = *stale_slot.get().expect("stale key captured");
        crate::game::api_values::install_parts(&[]).unwrap();
        crate::game::api_values::resolve_block_definitions(registry).unwrap();

        let index = block_state::prepare(registry).unwrap();
        publish_context();

        let dirt = index
            .to_api(registry.default_state("minecraft:dirt").unwrap())
            .unwrap()
            .block();
        let stone = index
            .to_api(registry.default_state("minecraft:stone").unwrap())
            .unwrap()
            .block();
        let mossy = index
            .to_api(registry.default_state("example:mossy_soil").unwrap())
            .unwrap()
            .block();
        assert_eq!(mod_api::__private::block_key_id(unresolved), None);

        // Before block tags are loaded: returns None, even for malformed tag input.
        publish(None, &index, registry, None);
        with_host(|host| {
            assert_eq!(host.block_in_tag(dirt, "minecraft:dirt"), None);
            assert_eq!(host.block_in_tag(dirt, "INVALID!"), None);
            assert_eq!(host.block_in_tag(unresolved, "minecraft:dirt"), None);
        })
        .expect("context published");

        // Loaded but empty block-tag table: resolved block returns Some(false), unresolved returns None.
        publish(None, &index, registry, Some(tag_tables(&[])));
        with_host(|host| {
            assert_eq!(host.block_in_tag(dirt, "dirt"), Some(false));
            assert_eq!(host.block_in_tag(unresolved, "dirt"), None);
        })
        .expect("context published");

        // Initial merged block tags (vanilla + content mod + >128-byte unqualified path) on a worker thread.
        let long_path = "long_worldgen_tag_path_".repeat(7);
        let long_qualified = format!("minecraft:{long_path}");
        let initial = tag_tables(&[
            ("minecraft:dirt", &["minecraft:dirt", "example:mossy_soil"]),
            ("example:custom_soil", &["example:mossy_soil"]),
            ("example:empty_tag", &[]),
            (&long_qualified, &["minecraft:dirt"]),
        ]);
        publish(None, &index, registry, Some(initial));

        let long_path_worker = long_path.clone();
        let worker_check = std::thread::spawn(move || {
            with_host(|host| {
                assert_eq!(host.block_in_tag(dirt, "minecraft:dirt"), Some(true));
                assert_eq!(host.block_in_tag(dirt, "dirt"), Some(true));
                assert_eq!(host.block_in_tag(dirt, ":dirt"), Some(true));
                assert_eq!(host.block_in_tag(dirt, &long_path_worker), Some(true));
                assert_eq!(host.block_in_tag(mossy, "dirt"), Some(true));
                assert_eq!(host.block_in_tag(mossy, "example:custom_soil"), Some(true));
                assert_eq!(host.block_in_tag(stone, "minecraft:dirt"), Some(false));
                assert_eq!(host.block_in_tag(stone, "dirt"), Some(false));
                // Missing, empty, and malformed tag names return Some(false) without panicking.
                assert_eq!(host.block_in_tag(dirt, "example:missing"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "example:empty_tag"), Some(false));
                assert_eq!(host.block_in_tag(dirt, ""), Some(false));
                assert_eq!(host.block_in_tag(dirt, ":"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "minecraft:"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "#dirt"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "#minecraft:dirt"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "..:dirt"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "INVALID:dirt"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "minecraft:DIRT"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "a:b:c"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "has space"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "café"), Some(false));
                assert_eq!(host.block_in_tag(dirt, "minecraft:café"), Some(false));
                // Unresolved block key returns None, even with a malformed tag.
                assert_eq!(host.block_in_tag(unresolved, "minecraft:dirt"), None);
                assert_eq!(host.block_in_tag(unresolved, "INVALID!"), None);
            })
            .expect("worker reads published worldgen host");
        });
        worker_check.join().unwrap();

        // Successful reload publishes the new tag table; a refused reload keeps the previous table.
        let mut items = Items::default();
        assert!(!items.tags_loaded(TagRegistry::Block));
        items.set_tags(
            TagRegistry::Block,
            HashMap::from([(
                "minecraft:dirt".to_owned(),
                vec!["minecraft:stone".to_owned()],
            )]),
        );
        assert!(items.tags_loaded(TagRegistry::Block));
        let reloaded = Arc::new(BlockTagTables::from_map(&items.block_tags));
        publish(None, &index, registry, Some(reloaded));
        with_host(|host| {
            assert_eq!(host.block_in_tag(dirt, "dirt"), Some(false));
            assert_eq!(host.block_in_tag(stone, "dirt"), Some(true));
            assert_eq!(host.block_in_tag(mossy, "example:custom_soil"), Some(false));
        })
        .expect("context published");

        // Refused reload (`prepare_parts` fails before publish) leaves the published tags intact.
        struct RefusedPart;
        #[mod_api::sunrise_part]
        impl mod_api::BlockPart for RefusedPart {}
        struct RefusedMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for RefusedMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let dirt = r.block_key("minecraft:dirt");
                r.block_part(dirt, RefusedPart);
            }
        }
        crate::game::api_values::install_parts(&[mod_api::ModEntry::new(
            "refused",
            Box::new(RefusedMod),
        )])
        .unwrap();
        let refused = mod_api::__private::prepare_parts(
            &HashMap::from([(
                "minecraft:dirt".to_owned(),
                HashSet::from(["minecraft:dirt".to_owned()]),
            )]),
            &HashMap::new(),
            mod_api::__private::KnownIds {
                block: &|_| false,
                item: &|_| false,
            },
        );
        assert!(refused.is_err());
        with_host(|host| {
            assert_eq!(host.block_in_tag(dirt, "dirt"), Some(false));
            assert_eq!(host.block_in_tag(stone, "dirt"), Some(true));
        })
        .expect("context published");
    }

    #[test]
    fn a_closed_world_retires_only_its_own_publication() {
        let _publishing = publishing();
        let registry = test_registry();
        crate::game::api_values::install_parts(&[]).unwrap();
        crate::game::api_values::resolve_block_definitions(registry).unwrap();
        let index = block_state::prepare(registry).unwrap();
        let publish = |publisher: &Publisher| {
            publish(publisher, None, &index, registry, None, Arc::from([]));
        };
        let (old, new) = (Publisher::default(), Publisher::default());
        publish(&old);
        publish(&new);
        drop(old);
        assert!(
            current_published().is_some(),
            "the new world keeps publishing"
        );
        drop(new);
        assert!(current_published().is_none());
    }

    #[test]
    fn publisher_retire_clears_publication_and_survival_mask_before_drop() {
        struct SurvivePart;
        #[mod_api::sunrise_part]
        impl mod_api::BlockPart for SurvivePart {
            fn can_survive(
                &self,
                _: mod_api::LevelSide<'_>,
                _: &mut mod_api::CanSurviveEvent,
            ) -> Option<bool> {
                Some(true)
            }
        }
        struct SurviveMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for SurviveMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let dirt = r.block_key("minecraft:dirt");
                r.block_part(dirt, SurvivePart);
            }
        }

        let _publishing = publishing();
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("retire", Box::new(SurviveMod))].into();
        mod_platform::testing::with_mods(mods.clone(), || {
            let registry: &'static BlockRegistry = Box::leak(Box::new(
                BlockRegistry::from_facts_json(FACTS.as_bytes()).unwrap(),
            ));
            crate::game::api_values::install_parts(&mods).unwrap();
            crate::game::api_values::resolve_block_definitions(registry).unwrap();
            let index = block_state::prepare(registry).unwrap();
            let parts = mod_api::__private::prepare_parts(
                &HashMap::new(),
                &HashMap::new(),
                mod_api::__private::KnownIds {
                    block: &|id| registry.default_state(id).is_some(),
                    item: &|_| false,
                },
            )
            .unwrap();
            let publisher = Publisher::default();
            assert_ne!(publisher.id(), 0);
            publish(
                &publisher,
                parts.as_ref(),
                &index,
                registry,
                None,
                Arc::from([]),
            );
            assert!(current_published().is_some());
            assert_eq!(survival_mask(), SurvivalHookMask::CAN_SURVIVE);

            publisher.retire();
            assert!(current_published().is_none());
            assert_eq!(survival_mask(), SurvivalHookMask::NONE);
            assert!(in_feature_for(Some(publisher.id()), current_published).is_none());
            drop(publisher);
        });
    }

    #[test]
    fn concurrent_publishers_pin_parts_tags_and_features_per_session() {
        struct SoilPart;
        #[mod_api::sunrise_part]
        impl mod_api::BlockPart for SoilPart {
            fn can_sustain_plant(
                &self,
                _: mod_api::LevelSide<'_>,
                _: &mut mod_api::CanSustainPlantEvent,
            ) -> Option<bool> {
                Some(true)
            }
        }
        struct PlantPart;
        #[mod_api::sunrise_part]
        impl mod_api::BlockPart for PlantPart {
            fn may_place_on(
                &self,
                _: mod_api::LevelSide<'_>,
                _: &mut mod_api::MayPlaceOnEvent,
            ) -> Option<bool> {
                Some(true)
            }
        }
        struct ConcurrentMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ConcurrentMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                r.block_part_tag("example:soil", SoilPart);
                r.block_part_tag("example:plant", PlantPart);
            }
        }

        let _publishing = publishing();
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "concurrent",
            Box::new(ConcurrentMod),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            let registry: &'static BlockRegistry = Box::leak(Box::new(
                BlockRegistry::from_facts_json(FACTS.as_bytes()).unwrap(),
            ));
            crate::game::api_values::install_parts(&mods).unwrap();
            crate::game::api_values::resolve_block_definitions(registry).unwrap();
            let index = block_state::prepare(registry).unwrap();
            publish_context();

            let dirt_state = index
                .to_api(registry.default_state("minecraft:dirt").unwrap())
                .unwrap();
            let stone_state = index
                .to_api(registry.default_state("minecraft:stone").unwrap())
                .unwrap();

            let tags_1 = HashMap::from([(
                "example:soil".to_owned(),
                HashSet::from(["minecraft:dirt".to_owned()]),
            )]);
            let tags_2 = HashMap::from([(
                "example:plant".to_owned(),
                HashSet::from(["minecraft:stone".to_owned()]),
            )]);
            let block_known = |id: &str| registry.default_state(id).is_some();
            let item_known = |_: &str| false;
            let known = || mod_api::__private::KnownIds {
                block: &block_known,
                item: &item_known,
            };
            let parts_1 =
                mod_api::__private::prepare_parts(&tags_1, &HashMap::new(), known()).unwrap();
            let parts_2 =
                mod_api::__private::prepare_parts(&tags_2, &HashMap::new(), known()).unwrap();

            let (p1, p2) = (Publisher::default(), Publisher::default());
            assert_ne!(p1.id(), 0);
            assert_ne!(p2.id(), 0);
            assert_ne!(p1.id(), p2.id());

            publish(
                &p1,
                parts_1.as_ref(),
                &index,
                registry,
                Some(Arc::new(BlockTagTables::from_map(&tags_1))),
                Arc::from([
                    "minecraft:vanilla".to_owned(),
                    "example:world_one".to_owned(),
                ]),
            );
            publish(
                &p2,
                parts_2.as_ref(),
                &index,
                registry,
                Some(Arc::new(BlockTagTables::from_map(&tags_2))),
                Arc::from([
                    "minecraft:vanilla".to_owned(),
                    "example:world_two".to_owned(),
                ]),
            );

            in_feature_for(Some(p1.id()), || {
                assert_eq!(survival_mask(), SurvivalHookMask::CAN_SUSTAIN_PLANT);
                let published = current_published().expect("p1 pinned");
                assert!(published.features.contains("example:world_one"));
                assert!(!published.features.contains("example:world_two"));
                assert_eq!(
                    mod_api::__private::worldgen_part_mods(HookId::CanSustainPlant, dirt_state),
                    vec!["concurrent"]
                );
                assert!(
                    mod_api::__private::worldgen_part_mods(HookId::MayPlaceOn, stone_state)
                        .is_empty()
                );
                with_host(|host| {
                    assert_eq!(
                        host.block_in_tag(dirt_state.block(), "example:soil"),
                        Some(true)
                    );
                    assert_eq!(
                        host.block_in_tag(stone_state.block(), "example:plant"),
                        Some(false)
                    );
                })
                .expect("p1 host");
            });

            in_feature_for(Some(p2.id()), || {
                assert_eq!(survival_mask(), SurvivalHookMask::MAY_PLACE_ON);
                let published = current_published().expect("p2 pinned");
                assert!(published.features.contains("example:world_two"));
                assert!(!published.features.contains("example:world_one"));
                assert_eq!(
                    mod_api::__private::worldgen_part_mods(HookId::MayPlaceOn, stone_state),
                    vec!["concurrent"]
                );
                assert!(
                    mod_api::__private::worldgen_part_mods(HookId::CanSustainPlant, dirt_state)
                        .is_empty()
                );
                with_host(|host| {
                    assert_eq!(
                        host.block_in_tag(stone_state.block(), "example:plant"),
                        Some(true)
                    );
                    assert_eq!(
                        host.block_in_tag(dirt_state.block(), "example:soil"),
                        Some(false)
                    );
                })
                .expect("p2 host");
            });

            in_feature_for(Some(0), || {
                assert!(current_published().is_none());
                assert_eq!(survival_mask(), SurvivalHookMask::NONE);
                assert!(with_host(|_| ()).is_none());
                assert!(
                    mod_api::__private::worldgen_part_mods(HookId::CanSustainPlant, dirt_state)
                        .is_empty()
                );
                assert!(
                    mod_api::__private::worldgen_part_mods(HookId::MayPlaceOn, stone_state)
                        .is_empty()
                );
            });

            p1.retire();
            in_feature_for(Some(p1.id()), || {
                assert!(current_published().is_none());
                assert_eq!(survival_mask(), SurvivalHookMask::NONE);
                assert!(with_host(|_| ()).is_none());
            });
            in_feature_for(Some(p2.id()), || {
                assert_eq!(survival_mask(), SurvivalHookMask::MAY_PLACE_ON);
                assert!(
                    current_published()
                        .unwrap()
                        .features
                        .contains("example:world_two")
                );
                assert_eq!(
                    mod_api::__private::worldgen_part_mods(HookId::MayPlaceOn, stone_state),
                    vec!["concurrent"]
                );
            });
            assert_eq!(survival_mask(), SurvivalHookMask::MAY_PLACE_ON);
        });
    }
}
