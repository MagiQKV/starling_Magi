//! Vanilla `context_int_provider` and `context_float_provider` JSON definitions loaded for binding.
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, sync::Arc};
use sunrise_core::identifier::Identifier;
use sunrise_world::loot::bind::{NamedFamily, NamedValues};

pub const NUMBER_PROVIDER_KINDS: [&str; 2] = ["context_int_provider", "context_float_provider"];

/// The raw `context_int_provider` / `context_float_provider` values of one data generation.
#[derive(Clone)]
pub struct Providers(Arc<Definitions>);

#[derive(Default)]
struct Definitions {
    ints: BTreeMap<String, Value>,   // LOOKUP
    floats: BTreeMap<String, Value>, // LOOKUP
}
fn load_dir(dir: &Path, namespace: &str, out: &mut BTreeMap<String, Value>) {
    let Ok(folder) = sunrise_world::json_folder::read(dir) else {
        return;
    };
    for file in &folder.files {
        if sunrise_world::json_folder::valid_resource_path(namespace, &file.name)
            && let Ok(bytes) = file.bytes()
            && let Ok(value) = serde_json::from_slice(bytes)
        {
            out.insert(format!("{namespace}:{}", file.name), value);
        }
    }
}
impl Definitions {
    fn load(root: &Path) -> Self {
        let mut ints = BTreeMap::new(); // LOOKUP
        let mut floats = BTreeMap::new(); // LOOKUP
        let mut namespaces: std::collections::BTreeSet<String> = // LOOKUP
            std::iter::once("minecraft".to_owned())
                .chain(sunrise_items::content_namespaces::namespaces(root))
                .collect();
        namespaces.extend(
            fs::read_dir(root.join("data"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned()),
        );
        // ORDER-FREE: sorted keys
        for namespace in namespaces {
            // ORDER-FREE: sorted keys
            let data = root.join("data").join(&namespace);
            load_dir(&data.join("context_int_provider"), &namespace, &mut ints);
            load_dir(
                &data.join("context_float_provider"),
                &namespace,
                &mut floats,
            );
        }
        Self { ints, floats }
    }
}

impl Providers {
    pub fn load(root: &Path) -> Self {
        Self(Arc::new(Definitions::load(root)))
    }
    /// The world's registry definitions: the enabled pack winner replaces
    /// each resource-root entry before the world publishes its tables.
    pub fn load_with(
        root: &Path,
        overlay: &sunrise_world::loot::PackOverlay<'_>,
    ) -> Result<Self, String> {
        let mut providers = Definitions::load(root);
        for (kind, table) in NUMBER_PROVIDER_KINDS
            .into_iter()
            .zip([&mut providers.ints, &mut providers.floats])
        {
            for (id, files) in overlay.kind(kind) {
                let value = serde_json::from_slice(sunrise_world::loot::PackOverlay::top(files))
                    .map_err(|error| format!("{kind} {id}: {error}"))?;
                if overlay.conditions.allows_id(&value, kind, id) {
                    table.insert(id.to_owned(), value);
                } else {
                    table.remove(id);
                }
            }
        }
        Ok(Self(Arc::new(providers)))
    }
    /// The accepted definitions, never a resource-file inventory.
    pub fn registry(&self, registry: &str) -> Option<&BTreeMap<String, Value>> {
        match registry {
            "minecraft:context_int_provider" => Some(&self.0.ints),
            "minecraft:context_float_provider" => Some(&self.0.floats),
            _ => None,
        }
    }
    /// Adds every loaded int and float provider to the generation's raw named values.
    pub fn insert_into(&self, named: &mut NamedValues) {
        for (family, table) in [
            (NamedFamily::IntProvider, &self.0.ints),
            (NamedFamily::FloatProvider, &self.0.floats),
        ] {
            for (id, value) in table {
                if let Ok(id) = Identifier::parse(id) {
                    named.insert(family, &id, value.clone());
                }
            }
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn empty() -> Self {
        Self(Arc::new(Definitions::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registry_reads_share_accepted_names_with_the_loaded_files() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-provider-entries-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let folder = root.join("data/example/context_int_provider/sub");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("value.json"), "17").unwrap();
        std::fs::write(folder.join("invalid.json"), "{").unwrap();
        std::fs::write(folder.join("Invalid_Name.json"), "19").unwrap();
        let providers = Providers::load(&root);
        let table = providers
            .registry("minecraft:context_int_provider")
            .unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.get("example:sub/value"), Some(&json!(17)));
        assert!(!table.contains_key("example:sub/invalid"));
        assert!(providers.registry("example:unknown").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn insert_into_files_each_provider_under_its_family() {
        let mut defs = Definitions::default();
        defs.ints.insert("example:abs".into(), json!(20));
        defs.floats.insert("example:half".into(), json!(0.5));
        let mut named = NamedValues::default();
        Providers(Arc::new(defs)).insert_into(&mut named);
        assert_eq!(
            named.get(NamedFamily::IntProvider, "example:abs"),
            Some(&json!(20))
        );
        assert_eq!(
            named.get(NamedFamily::FloatProvider, "example:half"),
            Some(&json!(0.5))
        );
        assert!(
            named
                .get(NamedFamily::IntProvider, "example:half")
                .is_none()
        );
    }
}
