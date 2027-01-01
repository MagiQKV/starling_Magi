//! The prepared vanilla data unit tests read, loaded once per test process.
//!
//! Decoding the block registry and reading the
//! movement tables takes seconds in a debug build, and a test that did it
//! for itself spent most of its time there. Tests only read these, so one
//! copy serves them all; each test still builds its own `World` over it.
#[cfg(test)]
use crate::{assets::Assets, blocks::BlockFacts, motion::MotionResources};
#[cfg(test)]
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};
#[cfg(test)]
use sunrise_world::block_collision::BlockCollisionRegistry;

#[cfg(test)]
pub(crate) struct Vanilla {
    /// The root everything below was read from: additional test data uses the same root.
    pub root: PathBuf,
    pub assets: Assets,
    pub facts: BlockFacts,
    pub collision: BlockCollisionRegistry<'static>,
    pub motion: MotionResources,
}

#[cfg(test)]
impl Vanilla {
    /// A collision binding of this test's own, for a test that marks part states: the marks live
    /// in the binding, so tests that share `collision` would see each other's.
    pub fn own_collision(&self) -> BlockCollisionRegistry<'static> {
        crate::collisions::load(&self.root, self.assets.registry).unwrap()
    }
    fn load(root: PathBuf) -> Self {
        let assets = Assets::load(&root).unwrap();
        let facts = BlockFacts::load(&root, assets.registry).unwrap();
        let collision = crate::collisions::load(&root, assets.registry).unwrap();
        let motion = MotionResources::load(&root, &assets).unwrap();
        Self {
            root,
            facts,
            assets,
            collision,
            motion,
        }
    }
}

/// The prepared vanilla data at `SUNRISE_TEST_RESOURCES`, or the checkout's
/// `.local/sunrise-client/<version>`; `None` when neither has it (CI).
#[cfg(test)]
pub(crate) fn vanilla() -> Option<&'static Vanilla> {
    static VANILLA: OnceLock<Option<Vanilla>> = OnceLock::new();
    let resources = VANILLA
        .get_or_init(|| {
            let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../.local/sunrise-client")
                        .join(sunrise_core::VANILLA_VERSION)
                });
            if !root.join("movement-properties.nbt").exists() {
                return None;
            }
            Some(Vanilla::load(root))
        })
        .as_ref();
    if resources.is_none() {
        report_missing();
    }
    resources
}

/// The prepared vanilla data through `prepared_test_root`, cached for the test process.
#[cfg(test)]
pub(crate) fn prepared_vanilla() -> &'static Vanilla {
    static PREPARED: OnceLock<Vanilla> = OnceLock::new();
    PREPARED.get_or_init(|| {
        let root = crate::prepared_test_root::prepared_root(&[&["movement-properties.nbt"]]);
        Vanilla::load(root)
    })
}

/// Motion tables for daily tests that require prepared resources rather than skipping without them.
#[cfg(test)]
pub(crate) fn prepared_motion() -> MotionResources {
    let root = crate::prepared_test_root::prepared_root(&[&[
        "sunrise-resources.json",
        "facts.json",
        "block-tags.json",
        "block-behaviours.json",
        "attributes.json",
        "movement-properties.nbt",
        "landing-definitions.json",
    ]]);
    let assets = Assets::load(&root).unwrap();
    MotionResources::load(&root, &assets).unwrap()
}

/// Attribute missing prepared data to every calling test, including cached misses.
pub(crate) fn report_missing() {
    use std::{
        io::Write,
        sync::{LazyLock, Mutex},
    };
    // LOOKUP
    static SKIPPED: LazyLock<Mutex<crate::fast_hash::FxHashSet<String>>> =
        LazyLock::new(|| Mutex::new(crate::fast_hash::FxHashSet::default()));
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed test>");
    let mut skipped = SKIPPED.lock().unwrap();
    if skipped.insert(name.to_owned()) {
        // One write, so concurrent tests never split the line that run_test_binaries.py reads.
        let line = format!(
            "skipped: no vanilla data; test={name}; skipped tests={}\n",
            skipped.len()
        );
        std::io::stderr()
            .lock()
            .write_all(line.as_bytes())
            .expect("writing missing-data skip report");
    }
}

/// A state table containing just air, for tests that don't need prepared resources.
#[cfg(test)]
pub(crate) fn air_registry() -> &'static sunrise_world::registry::BlockRegistry {
    use sunrise_world::registry::BlockRegistry;
    static REGISTRY: std::sync::OnceLock<BlockRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        BlockRegistry::from_facts_json(
            br#"{"defaults":{"minecraft:air":0},"states":[["air",true,false,"","minecraft:air"]]}"#
                .as_slice(),
        )
        .unwrap()
    })
}
