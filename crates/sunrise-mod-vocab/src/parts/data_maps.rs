//! Registration and lookup plumbing for mod-declared data maps (NeoForge's
//! `RegisterDataMapTypesEvent`).
use super::*;
use crate::world::data_maps::{DataMap, RawDataMap, RegisteredDataMap};

/// Object-safe low-level registrar trait for data maps.
/// Mods call [`Registrar::register_data_map`] or [`Registrar::register_data_map_by_name`] instead.
// hidden: typed helpers live on `dyn Registrar`; this object-safe layer is internal plumbing.
#[doc(hidden)]
pub trait DataMapsRegistrar {
    /// Register a data map descriptor lowered from [`DataMap`] or [`RawDataMap`].
    fn register_data_map_erased(&mut self, map: RawDataMap);
}

impl dyn Registrar + '_ {
    /// Register a typed data map for a built-in registry (`ItemKey`, `BlockKey`, ...) or a
    /// mod-declared custom static registry (`EntryKey<T>` where `T: CustomRegistryEntry`)
    /// (NeoForge's `RegisterDataMapTypesEvent#register`).
    ///
    /// Both `id` and the target registry must be valid namespaced identifiers; reserved
    /// built-in `(registry, id)` pairs, duplicate `(registry, id)` registrations, synced
    /// maps on non-synced or reloadable datapack registries, and `DataMapSync::Required`
    /// maps from a `side = "server"` package are refused at startup naming the mod.
    pub fn register_data_map<M: DataMap>(&mut self, map: M) {
        self.register_data_map_erased(RawDataMap::from_typed(map));
    }

    /// Register a by-name data map for a registry that has no typed key (such as a
    /// mod-declared datapack registry), paired with [`data_map_value`](crate::data_map_value)
    /// and [`data_map_entries`](crate::data_map_entries).
    ///
    /// Registries with a typed key use [`Registrar::register_data_map`].
    pub fn register_data_map_by_name(&mut self, map: RawDataMap) {
        self.register_data_map_erased(map);
    }
}

/// Metadata for one engine built-in NeoForge data map (`NeoForgeDataMaps.java`):
/// mods may read it and never re-register it, and `synced` marks whether it is
/// advertised and synced over the network (`neoforge:villager_compostables` has no
/// network codec in NeoForge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BuiltinDataMapSpec {
    /// Target registry identifier (for example `"minecraft:block"`).
    pub registry: &'static str,
    /// Built-in data map identifier (for example `"neoforge:flammable"`).
    pub id: &'static str,
    /// Whether this built-in map is advertised and synced to clients.
    pub synced: bool,
}

/// Single authoritative inventory of NeoForge's 12 built-in data maps.
pub const BUILTIN_DATA_MAPS: &[BuiltinDataMapSpec] = &[
    BuiltinDataMapSpec {
        registry: "minecraft:block",
        id: "neoforge:flammable",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:block",
        id: "neoforge:oxidizables",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:block",
        id: "neoforge:waxables",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:block",
        id: "neoforge:transformables",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:block_transformer",
        id: "neoforge:block_transform_appenders",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:entity_type",
        id: "neoforge:acceptable_villager_distances",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:entity_type",
        id: "neoforge:monster_room_mobs",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:entity_type",
        id: "neoforge:parrot_imitations",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:worldgen/biome",
        id: "neoforge:villager_types",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:villager_profession",
        id: "neoforge:raid_hero_gifts",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:game_event",
        id: "neoforge:vibration_frequencies",
        synced: true,
    },
    BuiltinDataMapSpec {
        registry: "minecraft:item",
        id: "neoforge:villager_compostables",
        synced: false,
    },
];

/// Look up one built-in NeoForge data map specification from [`BUILTIN_DATA_MAPS`] at compile time.
pub const fn builtin_data_map(id: &str) -> BuiltinDataMapSpec {
    let mut i = 0;
    while i < BUILTIN_DATA_MAPS.len() {
        let spec = BUILTIN_DATA_MAPS[i];
        let a = spec.id.as_bytes();
        let b = id.as_bytes();
        if a.len() == b.len() {
            let mut j = 0;
            let mut eq = true;
            while j < a.len() {
                if a[j] != b[j] {
                    eq = false;
                    break;
                }
                j += 1;
            }
            if eq {
                return spec;
            }
        }
        i += 1;
    }
    panic!("unknown built-in data map ID")
}

/// All startup-frozen data maps in the current installed epoch (`TEST_PARTS` first, then
/// the process-wide `INSTALLED`).
pub fn installed_data_maps() -> &'static [Arc<RegisteredDataMap>] {
    installed().map_or(&[], |installed| &installed.data_maps)
}
