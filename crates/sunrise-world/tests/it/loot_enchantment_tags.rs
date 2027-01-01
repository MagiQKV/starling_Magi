//! A loot load keeps an `enchantment` tag that names a mod's enchantment when the owner hands it
//! the bound tags: the loader's own scan of `data/*/enchantment` does not see every holder.
use std::collections::HashMap;
use sunrise_core::identifier::Identifier;
use sunrise_world::{
    item_defaults, loot,
    loot::{
        bind::{GenerationSources, LootRegistry},
        kinds::RegistryKind,
    },
    rows::{RegistryRows, RowRegistry},
};

struct NoSources;

impl RegistryRows for NoSources {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for NoSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

fn root() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    // The mod's enchantment is registered elsewhere; only the tag file names it.
    let tags = root.path().join("data/demo/tags/enchantment");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        tags.join("boosters.json"),
        r#"{"values":["minecraft:sharpness","demo:silence"]}"#,
    )
    .unwrap();
    std::fs::write(root.path().join("items.json"), "{}").unwrap();
    root
}

fn load(root: &std::path::Path, bound: &[(&str, &loot::RegistryTags)]) -> loot::LootData {
    let defaults = item_defaults::read(root).unwrap();
    loot::LootData::load_candidate_with_damage(
        root,
        &loot::PackOverlay::NONE,
        &defaults,
        &sunrise_world::damage_source::Catalog::default(),
        bound,
    )
    .and_then(|candidate| candidate.prepare(None, |_| {}, &NoSources))
    .unwrap()
}

#[test]
fn a_bound_enchantment_tag_keeps_a_mod_enchantment() {
    let root = root();
    let bound: loot::RegistryTags = HashMap::from([(
        "demo:boosters".to_owned(),
        vec!["minecraft:sharpness".to_owned(), "demo:silence".to_owned()],
    )]);
    let data = load(root.path(), &[("enchantment", &bound)]);
    assert!(data.in_tag("enchantment", "demo:boosters", "demo:silence"));
    assert!(data.in_tag("enchantment", "demo:boosters", "minecraft:sharpness"));
    assert!(!data.in_tag("enchantment", "demo:boosters", "minecraft:unbreaking"));
}

#[test]
fn without_bound_enchantment_tags_the_loader_scan_drops_the_mod_tag() {
    // What the owner hands over replaces the loader's scan: this is the failure it avoids.
    let data = load(root().path(), &[]);
    assert!(!data.in_tag("enchantment", "demo:boosters", "demo:silence"));
}
