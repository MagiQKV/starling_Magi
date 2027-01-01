//! Typed reads of data maps (NeoForge's `DataMapType` and `IWithData.getData`): the value the
//! server's data packs and mods' files gave a registry entry, after every pack was applied.
use crate::{
    Backend, BiomeKey, BiomeView, BlockEntityTypeKey, BlockKey, CustomRegistryEntry, EffectKey,
    EnchantmentKey, EntityTypeKey, EntryKey, FluidKey, Host, Identifier, ItemKey, NoBackend,
    ProfessionKey, RegistryName, Tag,
};
use entry::EntryName;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Whether and how a data map is synchronized to joining clients (NeoForge's
/// `DataMapType.Builder.synced(networkCodec, mandatory)`).
// no wire: startup-only registration policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DataMapSync {
    /// Server-only; never sent over the network (default).
    #[default]
    ServerOnly,
    /// Synced to Sunrise clients that declare this map; vanilla clients and clients
    /// without the map are allowed to join (`mandatory = false`).
    Optional,
    /// Synced to clients; clients (including vanilla clients) that do not declare this
    /// map as required are disconnected during configuration (`mandatory = true`).
    Required,
}

/// Read-only snapshot of loaded registries and tags lent to [`DataMap::merge`] and [`DataMap::remove_partial`].
pub trait DataMapContext {
    /// Canonical identifier of this data map's own entry registry.
    fn registry(&self) -> &Identifier;
    /// Whether `entry` is admitted in `registry` within this load snapshot.
    fn contains_entry(&self, registry: &Identifier, entry: &Identifier) -> bool;
    /// Bound members of `tag` in `registry` in tag order (`Some(vec![])` if bound empty, `None` if unbound).
    fn tag_members(&self, registry: &Identifier, tag: &Identifier) -> Option<Vec<Identifier>>;
    /// Expand a `HolderSet`-shaped value (`#tag`, admitted direct id, or list) in `registry`, or `None` if unresolved.
    fn holder_set(&self, registry: &Identifier, value: &Tag) -> Option<Vec<Identifier>> {
        match value {
            Tag::String(name) => {
                let name = name.to_string().ok()?;
                match name.strip_prefix('#') {
                    Some(tag) => self.tag_members(registry, &Identifier::parse(tag).ok()?),
                    None => {
                        let id = Identifier::parse(&name).ok()?;
                        self.contains_entry(registry, &id).then(|| vec![id])
                    }
                }
            }
            Tag::List(values) => values
                .iter()
                .map(|value| self.holder_set(registry, value))
                .collect::<Option<Vec<_>>>()
                .map(|each| each.concat()),
            _ => None,
        }
    }
}

/// The one typed data map trait for both built-in registries ([`ItemKey`], [`BlockKey`], ...)
/// and mod-declared custom static registries ([`EntryKey<T>`] where `T: CustomRegistryEntry`)
/// (NeoForge's `DataMapType<R, T>` / `AdvancedDataMapType<R, T, V>`).
///
/// Built-in NeoForge maps are already registered. They return each map's canonical
/// codec NBT representation (compounds for object codecs such as Float distances with
/// infinity preserved and Int frequencies, scalar `Int` weights for
/// `neoforge:monster_room_mobs`, and a `List` of transform compounds for
/// `neoforge:block_transform_appenders`). Mod-defined maps retain the JSON-to-NBT
/// mapping below.
///
/// Register a mod-defined map during [`Hooks::register`](crate::Hooks::register) with
/// [`Registrar::register_data_map`](crate::Registrar::register_data_map), then read an
/// entry's value with its key's `data` ([`ItemKey::data`], [`EntityTypeKey::data`],
/// [`EntryKey::data`]...), or by name with [`data_map_value`] and [`data_map_entries`].
/// Typed key reads return owned decoded values; reads by name borrow raw NBT from the host.
///
/// A value arrives as the NBT form of the JSON a file held: a whole number is an `Int`, or
/// a `Long` past `i32`, a fraction a `Double`, a boolean a `Byte`, an object a `Compound`
/// and an array a `List`. Files containing integers outside signed 64-bit range or `null`
/// at any nesting depth cannot be converted to NBT and are skipped atomically at load time
/// with an error log, preserving earlier layers.
/// Fractional/exponent JSON tokens use the parser's
/// `f64` value; empty and heterogeneous arrays retain their elements.
///
/// ```
/// use mod_api::{DataMap, DataMapSync, ItemKey, Tag};
/// /// `projecte:emc`: an item's EMC value.
/// struct Emc;
/// impl DataMap for Emc {
///     type Entry = ItemKey;
///     type Value = i64;
///     fn id(&self) -> &str {
///         "projecte:emc"
///     }
///     fn decode(&self, value: &Tag) -> Option<i64> {
///         match value {
///             Tag::Int(value) => Some(i64::from(*value)),
///             Tag::Long(value) => Some(*value),
///             _ => None,
///         }
///     }
///     fn sync(&self) -> DataMapSync {
///         DataMapSync::Optional
///     }
/// }
/// assert_eq!(Emc.id(), "projecte:emc");
/// assert_eq!(Emc.sync(), DataMapSync::Optional);
/// ```
pub trait DataMap: Send + Sync + 'static {
    /// The registry entries the map attaches values to: one of the [`DataMapEntry`] keys.
    type Entry: DataMapEntry;
    /// The owned result of decoding an entry's borrowed tag.
    type Value;
    /// Canonical namespaced map ID (`"chemlib:fuel"`).
    fn id(&self) -> &str;
    /// Decode an entry's merged NBT value, refusing another shape.
    fn decode(&self, value: &Tag) -> Option<Self::Value>;
    /// Sync policy ([`DataMapSync::ServerOnly`] by default).
    fn sync(&self) -> DataMapSync {
        DataMapSync::ServerOnly
    }
    /// Project a server-merged NBT value before sending it to clients
    /// (`DataMapType.networkCodec`).
    ///
    /// Returning `None` is a containment rule: projection failed, the engine logs once
    /// and leaves the entry out of the client snapshot. Default sends the tag unchanged.
    fn network_value(&self, value: &Tag) -> Option<Tag> {
        Some(value.clone())
    }
    /// Combine `existing` and `incoming` without `"replace": true` (`DataMapValueMerger`), using `context` for `HolderSet` lookups; default is last-wins.
    fn merge(
        &self,
        _context: &dyn DataMapContext,
        _entry: &Identifier,
        _existing: &Tag,
        incoming: &Tag,
    ) -> Result<Tag, String> {
        Ok(incoming.clone())
    }
    /// Apply a partial remover (`DataMapValueRemover`) using `context` for `HolderSet` lookups (`Ok(None)` drops the entry); default errors.
    fn remove_partial(
        &self,
        _context: &dyn DataMapContext,
        _entry: &Identifier,
        _existing: &Tag,
        _remover: &Tag,
    ) -> Result<Option<Tag>, String> {
        Err("data map does not support partial removers".into())
    }
    /// Whether `#tag` keys are allowed in `values` (`AdvancedDataMapType.supportsTags`).
    /// Default `true`.
    fn supports_tags(&self) -> bool {
        true
    }
    /// Every entry of this map with its value decoded through [`decode`](Self::decode), in
    /// entry-ID order (`IRegistryExtension.getDataMap`): the typed counterpart of
    /// [`data_map_entries`]. Each item is the entry's full ID and its value, or
    /// [`DataMapError::Undecodable`] for an entry whose value `decode` refuses, as the
    /// per-entry `data` read reports it; the other entries still follow. An unavailable map or
    /// one this host does not hold is the outer error. Values are decoded as the iterator
    /// advances, not stored; build the decoded map once in `data_maps_updated` if a mod reads
    /// it often.
    fn entries<'host>(
        &'host self,
        host: &'host dyn Host,
    ) -> Result<DataMapEntries<'host, Self>, DataMapError>
    where
        Self: Sized,
    {
        let rows = data_map_entries(host, <Self::Entry as entry::Entry>::REGISTRY, self.id())?;
        Ok(DataMapEntries {
            rows: rows.iter(),
            map: self,
        })
    }
}

/// The decoded rows of a whole data map, from [`DataMap::entries`]: `(entry ID, value)` in
/// entry-ID order, a refused decode as [`DataMapError::Undecodable`].
// no wire: a borrowed iterator over the host's published rows, read in the calling mod.
// exhaustive: its fields are private; only DataMap::entries builds one.
pub struct DataMapEntries<'host, M: DataMap> {
    rows: std::slice::Iter<'host, (String, Tag)>,
    map: &'host M,
}

impl<'host, M: DataMap> Iterator for DataMapEntries<'host, M> {
    type Item = (&'host str, Result<M::Value, DataMapError>);
    fn next(&mut self) -> Option<Self::Item> {
        let (id, value) = self.rows.next()?;
        Some((
            id.as_str(),
            self.map.decode(value).ok_or(DataMapError::Undecodable),
        ))
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.rows.size_hint()
    }
}

impl<M: DataMap> ExactSizeIterator for DataMapEntries<'_, M> {}

type NetworkValueFn = Box<dyn Fn(&Tag) -> Option<Tag> + Send + Sync>;
type MergeFn =
    Box<dyn Fn(&dyn DataMapContext, &Identifier, &Tag, &Tag) -> Result<Tag, String> + Send + Sync>;
type RemovePartialFn = Box<
    dyn Fn(&dyn DataMapContext, &Identifier, &Tag, &Tag) -> Result<Option<Tag>, String>
        + Send
        + Sync,
>;

/// Descriptor for a by-name data map on a registry that has no typed key
/// (such as a datapack registry), paired with [`data_map_value`] and [`data_map_entries`].
///
/// Registries with a typed key (built-in keys and custom static registries whose payload
/// implements [`CustomRegistryEntry`]) use [`DataMap`] +
/// [`Registrar::register_data_map`](crate::Registrar::register_data_map).
// no wire: startup-only registration descriptor holding mod callbacks.
#[non_exhaustive]
pub struct RawDataMap {
    pub(crate) registry: String,
    pub(crate) id: String,
    pub(crate) sync: DataMapSync,
    pub(crate) supports_tags: bool,
    pub(crate) network_value: NetworkValueFn,
    pub(crate) merge: MergeFn,
    pub(crate) remove_partial: RemovePartialFn,
}

impl std::fmt::Debug for RawDataMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawDataMap")
            .field("registry", &self.registry)
            .field("id", &self.id)
            .field("sync", &self.sync)
            .field("supports_tags", &self.supports_tags)
            .finish()
    }
}

impl RawDataMap {
    /// Start a by-name data map descriptor with the same defaults as [`DataMap`]
    /// ([`DataMapSync::ServerOnly`], `supports_tags = true`, identity `network_value`,
    /// last-wins `merge`, error `remove_partial`).
    pub fn new(registry: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            registry: registry.into(),
            id: id.into(),
            sync: DataMapSync::ServerOnly,
            supports_tags: true,
            network_value: Box::new(|value| Some(value.clone())),
            merge: Box::new(|_, _, _, incoming| Ok(incoming.clone())),
            remove_partial: Box::new(|_, _, _, _| {
                Err("data map does not support partial removers".into())
            }),
        }
    }

    /// Set the client synchronization policy ([`DataMap::sync`]).
    pub fn sync(mut self, sync: DataMapSync) -> Self {
        self.sync = sync;
        self
    }

    /// Set whether `#tag` keys are allowed in `values` ([`DataMap::supports_tags`]).
    pub fn supports_tags(mut self, supports_tags: bool) -> Self {
        self.supports_tags = supports_tags;
        self
    }

    /// Set the client projection callback ([`DataMap::network_value`]).
    ///
    /// Returning `None` is a containment rule: projection failed, the engine logs once
    /// and leaves the entry out of the client snapshot.
    pub fn network_value(
        mut self,
        f: impl Fn(&Tag) -> Option<Tag> + Send + Sync + 'static,
    ) -> Self {
        self.network_value = Box::new(f);
        self
    }

    /// Set the multi-layer merge callback ([`DataMap::merge`]).
    pub fn merge(
        mut self,
        f: impl Fn(&dyn DataMapContext, &Identifier, &Tag, &Tag) -> Result<Tag, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.merge = Box::new(f);
        self
    }

    /// Set the partial removal callback ([`DataMap::remove_partial`]).
    pub fn remove_partial(
        mut self,
        f: impl Fn(&dyn DataMapContext, &Identifier, &Tag, &Tag) -> Result<Option<Tag>, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.remove_partial = Box::new(f);
        self
    }

    /// The target registry ID as supplied by the caller.
    // hidden: the registrar lowers a RawDataMap by reading the registry as written; mods never read it back.
    #[doc(hidden)]
    pub fn raw_registry(&self) -> &str {
        &self.registry
    }

    /// The map ID as supplied by the caller.
    // hidden: the registrar lowers a RawDataMap by reading the id as written; mods never read it back.
    #[doc(hidden)]
    pub fn raw_id(&self) -> &str {
        &self.id
    }

    /// The configured sync policy.
    // hidden: the registrar lowers a RawDataMap by reading the sync policy as written; mods never read it back.
    #[doc(hidden)]
    pub fn raw_sync(&self) -> DataMapSync {
        self.sync
    }

    /// Lower a typed [`DataMap`] into a [`RawDataMap`] so both registration paths share
    /// one internal registration and panic-containment implementation.
    pub(crate) fn from_typed<M: DataMap>(map: M) -> Self {
        let registry = <M::Entry as entry::Entry>::REGISTRY.to_owned();
        let id = map.id().to_owned();
        let sync = map.sync();
        let supports_tags = map.supports_tags();
        let map = Arc::new(map);
        let net_map = Arc::clone(&map);
        let merge_map = Arc::clone(&map);
        let remove_map = map;
        Self {
            registry,
            id,
            sync,
            supports_tags,
            network_value: Box::new(move |value| net_map.network_value(value)),
            merge: Box::new(move |context, entry, existing, incoming| {
                merge_map.merge(context, entry, existing, incoming)
            }),
            remove_partial: Box::new(move |context, entry, existing, remover| {
                remove_map.remove_partial(context, entry, existing, remover)
            }),
        }
    }
}

/// Startup-validated, frozen data map registration held by an [`Installed`](crate::parts::Installed) epoch.
///
/// Engine plumbing only: exposed via `__private`, never re-exported from `mod_api`.
// no wire: engine-internal frozen registration holding mod callbacks.
// exhaustive: constructed only after startup validation.
pub struct RegisteredDataMap {
    owner_mod: &'static str,
    registry: Identifier,
    registry_str: String,
    id: Identifier,
    id_str: String,
    sync: DataMapSync,
    supports_tags: bool,
    network_value: NetworkValueFn,
    network_value_warned: AtomicBool,
    merge: MergeFn,
    remove_partial: RemovePartialFn,
    merge_poisoned: AtomicBool,
    remove_poisoned: AtomicBool,
}

impl std::fmt::Debug for RegisteredDataMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredDataMap")
            .field("owner_mod", &self.owner_mod)
            .field("registry", &self.registry_str)
            .field("id", &self.id_str)
            .field("sync", &self.sync)
            .field("supports_tags", &self.supports_tags)
            .finish()
    }
}

impl RegisteredDataMap {
    /// Construct a frozen data map registration after startup validation.
    pub fn from_raw(
        owner_mod: &'static str,
        registry: Identifier,
        id: Identifier,
        raw: RawDataMap,
    ) -> Self {
        let registry_str = registry.to_string();
        let id_str = id.to_string();
        Self {
            owner_mod,
            registry,
            registry_str,
            id,
            id_str,
            sync: raw.sync,
            supports_tags: raw.supports_tags,
            network_value: raw.network_value,
            network_value_warned: AtomicBool::new(false),
            merge: raw.merge,
            remove_partial: raw.remove_partial,
            merge_poisoned: AtomicBool::new(false),
            remove_poisoned: AtomicBool::new(false),
        }
    }

    /// Owning mod ID.
    pub fn owner_mod(&self) -> &'static str {
        self.owner_mod
    }

    /// Canonical namespaced target registry ID.
    pub fn registry(&self) -> &str {
        &self.registry_str
    }

    /// Parsed target registry identifier.
    pub fn registry_id(&self) -> &Identifier {
        &self.registry
    }

    /// Parsed canonical map identifier.
    pub fn id(&self) -> &Identifier {
        &self.id
    }

    /// Canonical namespaced map ID.
    pub fn id_str(&self) -> &str {
        &self.id_str
    }

    /// Synchronization policy.
    pub fn sync(&self) -> DataMapSync {
        self.sync
    }

    /// Whether `#tag` keys are allowed in `values`.
    pub fn supports_tags(&self) -> bool {
        self.supports_tags
    }

    /// Consume this descriptor and drop each mod-owned callback through `discard`,
    /// fencing each callback independently so a panicking destructor cannot unwind
    /// through another callback's destructor.
    pub fn discard_callbacks(self, mut discard: impl FnMut(&'static str, Box<dyn std::any::Any>)) {
        let owner = self.owner_mod;
        discard(owner, Box::new(self.network_value));
        discard(owner, Box::new(self.merge));
        discard(owner, Box::new(self.remove_partial));
    }

    /// Project a merged NBT value for client sync. If the owning mod is disabled, returns
    /// `None` without running the callback. If projection returns `None` or panics, logs once
    /// and omits the entry from the client snapshot (containment rule).
    pub fn project_network_value(&self, entry: &str, value: &Tag) -> Option<Tag> {
        if !crate::runtime::mod_enabled(self.owner_mod) {
            return None;
        }
        let projected = crate::runtime::contain_callback(
            || (self.network_value)(value),
            |payload| {
                if !self.network_value_warned.swap(true, Ordering::AcqRel) {
                    crate::runtime::log_and_queue_named_panic(
                        crate::runtime::installed(),
                        "data_map_network_value",
                        self.owner_mod,
                        Some(&self.id),
                        payload,
                    );
                }
            },
        );
        match projected {
            Some(Some(tag)) => Some(tag),
            Some(None) => {
                if !self.network_value_warned.swap(true, Ordering::AcqRel) {
                    log::warn!(
                        "Sunrise: data map {} on {} (mod {}): network_value projection failed for entry {entry}; omitting entry from client sync",
                        self.id_str,
                        self.registry_str,
                        self.owner_mod
                    );
                }
                None
            }
            None => None,
        }
    }

    /// Run this map's merger inside `runtime.rs`'s `Callback::DataMapMerge` panic boundary.
    pub fn merge(
        &self,
        context: &dyn DataMapContext,
        entry: &Identifier,
        existing: &Tag,
        incoming: &Tag,
    ) -> Result<Tag, String> {
        if !crate::runtime::mod_enabled(self.owner_mod) {
            return Err(format!(
                "mod {}: data_map_merge ({} on {}) skipped because the mod is disabled",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        if self.merge_poisoned.load(Ordering::Acquire) {
            return Err(format!(
                "mod {}: data_map_merge ({} on {}) is disabled after an earlier panic",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        if crate::runtime::session_named_callback_poisoned(
            crate::runtime::Callback::DataMapMerge,
            self.owner_mod,
            Some(&self.registry),
            &self.id,
        ) {
            self.merge_poisoned.store(true, Ordering::Release);
            return Err(format!(
                "mod {}: data_map_merge ({} on {}) is disabled after an earlier panic",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        match crate::runtime::call_session_named_callback(
            crate::runtime::Callback::DataMapMerge,
            self.owner_mod,
            Some(&self.registry),
            &self.id,
            "data_map_merge",
            || (self.merge)(context, entry, existing, incoming),
        ) {
            Ok(result) => result,
            Err(panic_msg) => {
                self.merge_poisoned.store(true, Ordering::Release);
                Err(panic_msg)
            }
        }
    }

    /// Run this map's partial remover inside `runtime.rs`'s `Callback::DataMapRemove` panic boundary.
    pub fn remove_partial(
        &self,
        context: &dyn DataMapContext,
        entry: &Identifier,
        existing: &Tag,
        remover: &Tag,
    ) -> Result<Option<Tag>, String> {
        if !crate::runtime::mod_enabled(self.owner_mod) {
            return Err(format!(
                "mod {}: data_map_remove ({} on {}) skipped because the mod is disabled",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        if self.remove_poisoned.load(Ordering::Acquire) {
            return Err(format!(
                "mod {}: data_map_remove ({} on {}) is disabled after an earlier panic",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        if crate::runtime::session_named_callback_poisoned(
            crate::runtime::Callback::DataMapRemove,
            self.owner_mod,
            Some(&self.registry),
            &self.id,
        ) {
            self.remove_poisoned.store(true, Ordering::Release);
            return Err(format!(
                "mod {}: data_map_remove ({} on {}) is disabled after an earlier panic",
                self.owner_mod, self.id_str, self.registry_str
            ));
        }
        match crate::runtime::call_session_named_callback(
            crate::runtime::Callback::DataMapRemove,
            self.owner_mod,
            Some(&self.registry),
            &self.id,
            "data_map_remove",
            || (self.remove_partial)(context, entry, existing, remover),
        ) {
            Ok(result) => result,
            Err(panic_msg) => {
                self.remove_poisoned.store(true, Ordering::Release);
                Err(panic_msg)
            }
        }
    }
}

/// A registry entry a data map can attach a value to through a typed key. Sealed: a registry
/// without one is read by name with [`data_map_value`].
pub trait DataMapEntry: entry::Entry {}

mod entry {
    use super::*;

    // exhaustive: the sealed lookup represents only resident or pinned registry names.
    pub enum EntryName<'a> {
        Borrowed(&'a str),
        Pinned(RegistryName),
    }

    impl EntryName<'_> {
        pub(super) fn as_str(&self) -> &str {
            match self {
                Self::Borrowed(id) => id,
                Self::Pinned(id) => id.as_str(),
            }
        }
    }

    /// Common read-only lookup surface shared by [`Backend`] and [`crate::ReloadContext`].
    pub trait DataMapReader {
        fn data_map_value(
            &self,
            registry: &str,
            entry: &str,
            map: &str,
        ) -> Result<Option<&crate::Tag>, DataMapError>;
        fn game_event_key_id(
            &self,
            key: crate::GameEventKey,
        ) -> Result<RegistryName, crate::GameEventKeyError>;
        fn item_key_id(&self, key: ItemKey) -> Option<&str>;
        fn block_key_id(&self, key: BlockKey) -> Option<&str>;
        fn fluid_key_id(&self, key: FluidKey) -> Option<&str>;
        fn effect_key_id(&self, key: EffectKey) -> Option<&str>;
        fn entity_type_key_id(&self, key: EntityTypeKey) -> Option<RegistryName>;
        fn enchantment_key_id(&self, key: EnchantmentKey) -> Option<RegistryName>;
        fn block_entity_type_key_id(&self, key: BlockEntityTypeKey) -> Option<&str>;
        fn biome_key_id(&self, key: &BiomeKey) -> Result<&str, crate::BiomeKeyError>;
        fn profession_key_id(&self, key: &ProfessionKey) -> Result<&str, DataMapError>;
    }

    impl DataMapReader for &(dyn Backend + '_) {
        fn data_map_value(
            &self,
            registry: &str,
            entry: &str,
            map: &str,
        ) -> Result<Option<&crate::Tag>, DataMapError> {
            crate::prelude::DataMapsBackend::data_map_value(*self, registry, entry, map)
        }
        fn game_event_key_id(
            &self,
            key: crate::GameEventKey,
        ) -> Result<RegistryName, crate::GameEventKeyError> {
            crate::prelude::KeysBackend::game_event_key_id(*self, key)
        }
        fn item_key_id(&self, key: ItemKey) -> Option<&str> {
            crate::prelude::KeysBackend::item_key_id(*self, key)
        }
        fn block_key_id(&self, key: BlockKey) -> Option<&str> {
            crate::prelude::KeysBackend::block_key_id(*self, key)
        }
        fn fluid_key_id(&self, key: FluidKey) -> Option<&str> {
            crate::prelude::KeysBackend::fluid_key_id(*self, key)
        }
        fn effect_key_id(&self, key: EffectKey) -> Option<&str> {
            crate::prelude::KeysBackend::effect_key_id(*self, key)
        }
        fn entity_type_key_id(&self, key: EntityTypeKey) -> Option<RegistryName> {
            crate::prelude::KeysBackend::entity_type_key_id(*self, key)
        }
        fn enchantment_key_id(&self, key: EnchantmentKey) -> Option<RegistryName> {
            crate::prelude::KeysBackend::enchantment_key_id(*self, key)
        }
        fn block_entity_type_key_id(&self, key: BlockEntityTypeKey) -> Option<&str> {
            crate::prelude::KeysBackend::block_entity_type_key_id(*self, key)
        }
        fn biome_key_id(&self, key: &BiomeKey) -> Result<&str, crate::BiomeKeyError> {
            crate::prelude::KeysBackend::biome_view(*self, key).map(|view| view.id())
        }
        fn profession_key_id(&self, key: &ProfessionKey) -> Result<&str, DataMapError> {
            crate::prelude::KeysBackend::profession_key_id(*self, key)
        }
    }

    impl DataMapReader for &(dyn crate::ReloadContext + '_) {
        fn data_map_value(
            &self,
            registry: &str,
            entry: &str,
            map: &str,
        ) -> Result<Option<&crate::Tag>, DataMapError> {
            crate::ReloadContext::data_map_value(*self, registry, entry, map)
        }
        fn game_event_key_id(
            &self,
            key: crate::GameEventKey,
        ) -> Result<RegistryName, crate::GameEventKeyError> {
            crate::ReloadContext::game_event_key_id(*self, key)
        }
        fn item_key_id(&self, key: ItemKey) -> Option<&str> {
            crate::ReloadContext::item_key_id(*self, key)
        }
        fn block_key_id(&self, key: BlockKey) -> Option<&str> {
            crate::ReloadContext::block_key_id(*self, key)
        }
        fn fluid_key_id(&self, key: FluidKey) -> Option<&str> {
            crate::ReloadContext::fluid_key_id(*self, key)
        }
        fn effect_key_id(&self, key: EffectKey) -> Option<&str> {
            crate::ReloadContext::effect_key_id(*self, key)
        }
        fn entity_type_key_id(&self, key: EntityTypeKey) -> Option<RegistryName> {
            crate::ReloadContext::entity_type_key_id(*self, key)
        }
        fn enchantment_key_id(&self, key: EnchantmentKey) -> Option<RegistryName> {
            crate::ReloadContext::enchantment_key_id(*self, key)
        }
        fn block_entity_type_key_id(&self, key: BlockEntityTypeKey) -> Option<&str> {
            crate::ReloadContext::block_entity_type_key_id(*self, key)
        }
        fn biome_key_id(&self, key: &BiomeKey) -> Result<&str, crate::BiomeKeyError> {
            crate::ReloadContext::biome_key_id(*self, key)
        }
        fn profession_key_id(&self, key: &ProfessionKey) -> Result<&str, DataMapError> {
            crate::ReloadContext::profession_key_id(*self, key)
        }
    }

    /// The registry an entry is in, and its id there through a read-only data-map source.
    pub trait Entry {
        /// The registry's id.
        const REGISTRY: &'static str;
        /// The entry's full registry id.
        fn id<'a>(&self, reader: &'a dyn DataMapReader) -> Result<EntryName<'a>, DataMapError>;
    }
}

/// `DataMapEntry` and `data` for a key whose id the keys backend answers.
macro_rules! typed_entries {
    ($($key:ty => $registry:literal, $id:ident;)+) => {$(
        impl DataMapEntry for $key {}
        impl entry::Entry for $key {
            const REGISTRY: &'static str = $registry;
            fn id<'a>(
                &self,
                reader: &'a dyn entry::DataMapReader,
            ) -> Result<EntryName<'a>, DataMapError> {
                reader.$id(*self).into_result()
            }
        }
        impl $key {
            /// This entry's value in data map `map` (`Holder.getData`), as the server's data
            /// packs and mods' files left it: the newest file wins, a `#tag` entry gives every
            /// entry in the tag its value, `replace` and `remove` apply, and conditional files
            /// and values count only when their conditions hold. `Ok(None)` where the map
            /// gives this entry no value. A present value is decoded into an owned `M::Value`
            /// that can outlive the host borrow. A refused decode is [`DataMapError::Undecodable`],
            /// not an absent value.
            /// A key that this host cannot name returns `DataMapError::InvalidKey`
            /// when its registry is available to the host.
            ///
            /// Server side: the server merges the maps when its data loads, on a world's first
            /// open and after every `/reload`, and a read sees the last load whole, never a mix
            /// of two. Readable from `data_maps_updated` on, in the world and while data
            /// reloads. A reload that drops a value drops it here too.
            pub fn data<M: DataMap<Entry = $key>>(
                self,
                host: &dyn Host,
                map: &M,
            ) -> Result<Option<M::Value>, DataMapError> {
                data(&self, host, map)
            }
        }
    )+};
}
trait KeyIdResult<'a> {
    fn into_result(self) -> Result<EntryName<'a>, DataMapError>;
}
impl<'a> KeyIdResult<'a> for Option<&'a str> {
    fn into_result(self) -> Result<EntryName<'a>, DataMapError> {
        self.map(EntryName::Borrowed)
            .ok_or(DataMapError::InvalidKey)
    }
}
impl<'a> KeyIdResult<'a> for Option<RegistryName> {
    fn into_result(self) -> Result<EntryName<'a>, DataMapError> {
        self.map(EntryName::Pinned).ok_or(DataMapError::InvalidKey)
    }
}
impl<'a> KeyIdResult<'a> for Result<RegistryName, crate::GameEventKeyError> {
    fn into_result(self) -> Result<EntryName<'a>, DataMapError> {
        self.map(EntryName::Pinned).map_err(|error| match error {
            crate::GameEventKeyError::Unavailable => DataMapError::Unavailable,
            crate::GameEventKeyError::InvalidKey => DataMapError::InvalidKey,
        })
    }
}
typed_entries! {
    crate::GameEventKey => "minecraft:game_event", game_event_key_id;
    ItemKey => "minecraft:item", item_key_id;
    BlockKey => "minecraft:block", block_key_id;
    FluidKey => "minecraft:fluid", fluid_key_id;
    EffectKey => "minecraft:mob_effect", effect_key_id;
    EntityTypeKey => "minecraft:entity_type", entity_type_key_id;
    EnchantmentKey => "minecraft:enchantment", enchantment_key_id;
    BlockEntityTypeKey => "minecraft:block_entity_type", block_entity_type_key_id;
}
impl DataMapEntry for BiomeKey {}
impl entry::Entry for BiomeKey {
    const REGISTRY: &'static str = "minecraft:worldgen/biome";
    fn id<'a>(&self, reader: &'a dyn entry::DataMapReader) -> Result<EntryName<'a>, DataMapError> {
        reader
            .biome_key_id(self)
            .map(EntryName::Borrowed)
            .map_err(|error| match error {
                crate::BiomeKeyError::Unavailable => DataMapError::Unavailable,
                crate::BiomeKeyError::InvalidIdentifier
                | crate::BiomeKeyError::UnknownBiome
                | crate::BiomeKeyError::WrongGeneration => DataMapError::InvalidKey,
            })
    }
}
impl BiomeKey {
    /// Read this biome's data as for [`ItemKey::data`], validating the key against the
    /// currently installed biome registry (the server's world biome registry or a joined
    /// client's synced biome registry). Unknown biomes return [`DataMapError::InvalidKey`];
    /// no installed registry returns `Unavailable`.
    pub fn data<M: DataMap<Entry = BiomeKey>>(
        &self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        data(self, host, map)
    }
}
impl BiomeView<'_> {
    /// Read this scoped biome view's data as for [`ItemKey::data`]. A view from another world
    /// or world-data generation returns [`DataMapError::InvalidKey`]; no installed registry
    /// returns `Unavailable`.
    pub fn data<M: DataMap<Entry = BiomeKey>>(
        self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
        let id = backend.biome_view_id(self).map_err(|error| match error {
            crate::BiomeKeyError::Unavailable => DataMapError::Unavailable,
            crate::BiomeKeyError::InvalidIdentifier
            | crate::BiomeKeyError::UnknownBiome
            | crate::BiomeKeyError::WrongGeneration => DataMapError::InvalidKey,
        })?;
        match backend.data_map_value(<BiomeKey as entry::Entry>::REGISTRY, id, map.id())? {
            Some(value) => map.decode(value).map(Some).ok_or(DataMapError::Undecodable),
            None => Ok(None),
        }
    }
}
impl DataMapEntry for ProfessionKey {}
impl entry::Entry for ProfessionKey {
    const REGISTRY: &'static str = "minecraft:villager_profession";
    fn id<'a>(&self, reader: &'a dyn entry::DataMapReader) -> Result<EntryName<'a>, DataMapError> {
        reader.profession_key_id(self).map(EntryName::Borrowed)
    }
}
impl ProfessionKey {
    /// This profession's value in data map `map`, as for [`ItemKey::data`], validating the
    /// key's name against the installed villager profession table. Returns
    /// [`DataMapError::Unavailable`] if no profession table is installed, or
    /// [`DataMapError::InvalidKey`] if the profession is not registered in the active table.
    pub fn data<M: DataMap<Entry = ProfessionKey>>(
        &self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        data(self, host, map)
    }
}

impl<T: CustomRegistryEntry> DataMapEntry for EntryKey<T> {}
impl<T: CustomRegistryEntry> entry::Entry for EntryKey<T> {
    const REGISTRY: &'static str = T::REGISTRY.id();
    fn id<'a>(&self, _reader: &'a dyn entry::DataMapReader) -> Result<EntryName<'a>, DataMapError> {
        crate::parts::custom_registry::<T>(T::REGISTRY.id())
            .and_then(|registry| registry.id_str_of(*self))
            .map(EntryName::Borrowed)
            .ok_or(DataMapError::InvalidKey)
    }
}
impl<T: CustomRegistryEntry> EntryKey<T> {
    /// Read this custom-registry entry's decoded value in data map `map`,
    /// identically to [`ItemKey::data`].
    pub fn data<M: DataMap<Entry = EntryKey<T>>>(
        self,
        host: &dyn Host,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        data(&self, host, map)
    }
}

/// Why a data map read has no answer. An entry the map gives no value is `Ok(None)`, not one of
/// these. An empty map yields an empty slice from [`data_map_entries`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum DataMapError {
    /// No data maps are loaded here: a client that has not received synced data maps, a server
    /// before its world's data first loads, or a host with no game behind it.
    Unavailable,
    /// This side has a data-map publication, but it does not contain the requested map for this
    /// registry (for example, it was not registered during startup, or on a client it was not
    /// synced).
    UnknownType,
    /// A typed read's [`DataMap::decode`] refused the entry's NBT value.
    Undecodable,
    /// The key has no registry name in this host, or belongs to another world or generation.
    InvalidKey,
}
impl NoBackend for DataMapError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// `entry`'s value in `map`, decoded through any read-only data-map source.
fn read_data<M: DataMap>(
    entry: &M::Entry,
    reader: &dyn entry::DataMapReader,
    map: &M,
) -> Result<Option<M::Value>, DataMapError> {
    let id = entry::Entry::id(entry, reader)?;
    let registry = <M::Entry as entry::Entry>::REGISTRY;
    match reader.data_map_value(registry, id.as_str(), map.id())? {
        Some(value) => map.decode(value).map(Some).ok_or(DataMapError::Undecodable),
        None => Ok(None),
    }
}

/// `entry`'s value in `map`, decoded.
fn data<M: DataMap>(
    entry: &M::Entry,
    host: &dyn Host,
    map: &M,
) -> Result<Option<M::Value>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    read_data(entry, &backend, map)
}

/// Entry `entry` of registry `registry`: its raw NBT value in data map `map`
/// (`IRegistryExtension.getData`). A bare entry id uses the `minecraft` namespace.
/// `Ok(None)` means the map has no value for this entry. A host without loaded maps or an
/// unknown map type returns a [`DataMapError`].
///
/// The tag borrows from the host's published data, not the lookup IDs. Use `Option::cloned`
/// only if you need the raw value after the host borrow ends.
pub fn data_map_value<'host>(
    host: &'host dyn Host,
    registry: &str,
    entry: &str,
    map: &str,
) -> Result<Option<&'host Tag>, DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    backend.data_map_value(registry, entry, map)
}

/// The whole published data map `map` of `registry`, sorted by entry ID
/// (`IRegistryExtension.getDataMap`). A known empty map yields an empty slice; unavailable
/// maps or an unknown type return a [`DataMapError`], not an empty slice.
///
/// The slice borrows from the host's published data, not the lookup IDs. Iterate by
/// reference, or call `to_vec` only if you need all the rows after that borrow ends.
pub fn data_map_entries<'host>(
    host: &'host dyn Host,
    registry: &str,
    map: &str,
) -> Result<&'host [(String, Tag)], DataMapError> {
    let backend = crate::backend_of(host).ok_or_else(DataMapError::no_backend)?;
    backend.data_map_entries(registry, map)
}

impl dyn crate::ReloadContext + '_ {
    /// Entry `entry`'s decoded value in data map `map`, for reload hooks such as
    /// `data_maps_updated`.
    pub fn data_map<M: DataMap>(
        &self,
        entry: &M::Entry,
        map: &M,
    ) -> Result<Option<M::Value>, DataMapError> {
        read_data(entry, &self, map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host with two registered maps. The stick's EMC has the wrong NBT type.
    struct Maps {
        emc: [(String, Tag); 2],
        hardness: [(String, Tag); 1],
    }
    impl Maps {
        fn new() -> Self {
            Self {
                emc: [
                    ("test:coal".into(), Tag::Int(10)),
                    ("test:stick".into(), Tag::String("ten".into())),
                ],
                hardness: [("test:stone".into(), Tag::Long(3))],
            }
        }
    }
    impl crate::host::data_maps::DataMapsBackend for Maps {
        fn data_map_value(
            &self,
            registry: &str,
            entry: &str,
            map: &str,
        ) -> Result<Option<&Tag>, DataMapError> {
            Ok(self
                .data_map_entries(registry, map)?
                .iter()
                .find_map(|(id, value)| (id.as_str() == entry).then_some(value)))
        }
        fn data_map_entries(
            &self,
            registry: &str,
            map: &str,
        ) -> Result<&[(String, Tag)], DataMapError> {
            match (registry, map) {
                ("minecraft:item", "test:emc") => Ok(&self.emc),
                ("minecraft:block", "test:hardness") => Ok(&self.hardness),
                _ => Err(DataMapError::UnknownType),
            }
        }
    }
    impl crate::host::keys::KeysBackend for Maps {
        fn item_key_id(&self, key: ItemKey) -> Option<&str> {
            ["test:coal", "test:stick", "test:air"]
                .get(key.0 as usize)
                .copied()
        }
        fn block_key_id(&self, key: BlockKey) -> Option<&str> {
            ["test:stone", "test:dirt"].get(key.0 as usize).copied()
        }
    }
    impl Host for Maps {
        fn backend(&self) -> Option<crate::BackendRef<'_>> {
            Some(crate::BackendRef::of(self))
        }
    }
    crate::impl_host_areas!(Maps);
    crate::impl_backend_areas!(Maps, except(data_maps, keys));
    impl Backend for Maps {}

    /// No game behind it.
    struct Bare;
    impl Host for Bare {}
    crate::impl_host_areas!(Bare);

    fn item_registry() -> &'static Identifier {
        static ITEM: std::sync::OnceLock<Identifier> = std::sync::OnceLock::new();
        ITEM.get_or_init(|| id("minecraft:item"))
    }

    /// A load with no tags or entries to expand.
    struct NoTags;
    impl DataMapContext for NoTags {
        fn registry(&self) -> &Identifier {
            item_registry()
        }
        fn contains_entry(&self, _: &Identifier, _: &Identifier) -> bool {
            false
        }
        fn tag_members(&self, _: &Identifier, _: &Identifier) -> Option<Vec<Identifier>> {
            None
        }
    }

    /// Snapshot with `minecraft:item` and `test:module` entries, populated and bound-empty tags.
    struct Logs;
    impl DataMapContext for Logs {
        fn registry(&self) -> &Identifier {
            item_registry()
        }
        fn contains_entry(&self, registry: &Identifier, entry: &Identifier) -> bool {
            match registry.as_str() {
                "minecraft:item" => matches!(
                    entry.as_str(),
                    "minecraft:stone" | "minecraft:oak_log" | "minecraft:birch_log"
                ),
                "test:module" => matches!(entry.as_str(), "test:jetpack" | "test:visor"),
                _ => false,
            }
        }
        fn tag_members(&self, registry: &Identifier, tag: &Identifier) -> Option<Vec<Identifier>> {
            match (registry.as_str(), tag.as_str()) {
                ("minecraft:item", "minecraft:logs") => {
                    Some(vec![id("minecraft:oak_log"), id("minecraft:birch_log")])
                }
                ("minecraft:item", "test:shared") => Some(vec![id("minecraft:stone")]),
                ("minecraft:item", "test:empty") => Some(Vec::new()),
                ("test:module", "test:shared") => Some(vec![id("test:jetpack"), id("test:visor")]),
                ("test:module", "test:empty") => Some(Vec::new()),
                _ => None,
            }
        }
    }

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    fn names(ids: Option<Vec<Identifier>>) -> Option<Vec<String>> {
        ids.map(|ids| ids.iter().map(ToString::to_string).collect())
    }

    /// Context resolves tags, bound empty tags, and admitted IDs in any selected registry and refuses missing ones.
    #[test]
    fn a_context_expands_a_tag_value_and_refuses_what_it_cannot_resolve() {
        let items = id("minecraft:item");
        let modules = id("test:module");
        let unknown_reg = id("test:unknown_registry");

        assert_eq!(Logs.registry(), &items);
        assert_eq!(
            names(Logs.holder_set(&items, &Tag::String("#minecraft:logs".into()))),
            Some(vec![
                "minecraft:oak_log".to_string(),
                "minecraft:birch_log".into()
            ])
        );
        assert_eq!(
            names(Logs.holder_set(&items, &Tag::String("#test:empty".into()))),
            Some(Vec::new())
        );
        assert_eq!(
            names(Logs.holder_set(&items, &Tag::String("minecraft:stone".into()))),
            Some(vec!["minecraft:stone".to_string()])
        );
        assert_eq!(
            Logs.holder_set(&items, &Tag::String("test:missing_item".into())),
            None
        );
        assert_eq!(
            names(Logs.holder_set(
                &items,
                &Tag::List(vec![
                    Tag::String("minecraft:stone".into()),
                    Tag::String("#test:empty".into()),
                    Tag::String("#minecraft:logs".into()),
                ])
            )),
            Some(vec![
                "minecraft:stone".to_string(),
                "minecraft:oak_log".into(),
                "minecraft:birch_log".into(),
            ])
        );
        assert_eq!(
            Logs.holder_set(
                &items,
                &Tag::List(vec![
                    Tag::String("minecraft:stone".into()),
                    Tag::String("test:missing_item".into()),
                ])
            ),
            None
        );
        assert_eq!(
            Logs.holder_set(&items, &Tag::String("#minecraft:planks".into())),
            None
        );
        assert_eq!(Logs.holder_set(&items, &Tag::Int(1)), None);
        assert_eq!(
            Logs.holder_set(
                &items,
                &Tag::List(vec![Tag::String("#minecraft:planks".into())])
            ),
            None
        );

        // Cross-registry lookup reads the value's registry without colliding with the map's key registry.
        assert_eq!(
            names(Logs.holder_set(&modules, &Tag::String("#test:shared".into()))),
            Some(vec!["test:jetpack".to_string(), "test:visor".into()])
        );
        assert_eq!(
            names(Logs.holder_set(&items, &Tag::String("#test:shared".into()))),
            Some(vec!["minecraft:stone".to_string()])
        );
        assert_eq!(
            names(Logs.holder_set(&modules, &Tag::String("#test:empty".into()))),
            Some(Vec::new())
        );
        assert_eq!(
            names(Logs.holder_set(&modules, &Tag::String("test:jetpack".into()))),
            Some(vec!["test:jetpack".to_string()])
        );
        assert_eq!(
            Logs.holder_set(&modules, &Tag::String("minecraft:stone".into())),
            None
        );
        assert_eq!(
            Logs.holder_set(&unknown_reg, &Tag::String("#test:shared".into())),
            None
        );
        assert_eq!(
            Logs.holder_set(&unknown_reg, &Tag::String("test:jetpack".into())),
            None
        );
    }

    /// A typed map's own `merge` and `remove_partial` receive the load context.
    #[test]
    fn a_typed_merger_receives_the_load_context() {
        struct Union;
        impl DataMap for Union {
            type Entry = ItemKey;
            type Value = ();
            fn id(&self) -> &str {
                "test:union"
            }
            fn decode(&self, _: &Tag) -> Option<()> {
                Some(())
            }
            fn merge(
                &self,
                context: &dyn DataMapContext,
                _: &Identifier,
                existing: &Tag,
                incoming: &Tag,
            ) -> Result<Tag, String> {
                let registry = context.registry();
                let mut members = context
                    .holder_set(registry, existing)
                    .ok_or("unresolved existing")?;
                members.extend(
                    context
                        .holder_set(registry, incoming)
                        .ok_or("unresolved incoming")?,
                );
                Ok(Tag::List(
                    members
                        .iter()
                        .map(|member| Tag::String(member.as_str().into()))
                        .collect(),
                ))
            }
            fn remove_partial(
                &self,
                context: &dyn DataMapContext,
                _: &Identifier,
                existing: &Tag,
                remover: &Tag,
            ) -> Result<Option<Tag>, String> {
                let registry = context.registry();
                let current = context
                    .holder_set(registry, existing)
                    .ok_or("unresolved existing")?;
                let drop = context
                    .holder_set(registry, remover)
                    .ok_or("unresolved remover")?;
                let kept: Vec<Tag> = current
                    .into_iter()
                    .filter(|member| !drop.contains(member))
                    .map(|member| Tag::String(member.as_str().into()))
                    .collect();
                Ok((!kept.is_empty()).then_some(Tag::List(kept)))
            }
        }
        let map = RegisteredDataMap::from_raw(
            "union_mod",
            id("minecraft:item"),
            id("test:union"),
            RawDataMap::from_typed(Union),
        );
        assert_eq!(
            map.merge(
                &Logs,
                &id("minecraft:coal"),
                &Tag::String("minecraft:stone".into()),
                &Tag::String("#minecraft:logs".into()),
            ),
            Ok(Tag::List(vec![
                Tag::String("minecraft:stone".into()),
                Tag::String("minecraft:oak_log".into()),
                Tag::String("minecraft:birch_log".into()),
            ]))
        );
        assert_eq!(
            map.remove_partial(
                &Logs,
                &id("minecraft:coal"),
                &Tag::List(vec![
                    Tag::String("minecraft:stone".into()),
                    Tag::String("minecraft:oak_log".into()),
                ]),
                &Tag::String("#minecraft:logs".into()),
            ),
            Ok(Some(Tag::List(vec![Tag::String("minecraft:stone".into())])))
        );
    }

    fn number(value: &Tag) -> Option<i64> {
        match value {
            Tag::Int(value) => Some(i64::from(*value)),
            Tag::Long(value) => Some(*value),
            _ => None,
        }
    }
    struct Emc;
    impl DataMap for Emc {
        type Entry = ItemKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:emc"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }
    struct Hardness;
    impl DataMap for Hardness {
        type Entry = BlockKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:hardness"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }
    /// #7369: the whole map, decoded with the map's own `decode`, in entry-ID order; the
    /// stick's string refuses as `Undecodable` and the walk goes on. An unregistered map and a
    /// host with no game are the outer error.
    #[test]
    fn a_whole_map_reads_decoded_in_entry_order() {
        let maps = Maps::new();
        let rows: Vec<_> = Emc.entries(&maps).unwrap().collect();
        assert_eq!(
            rows,
            [
                ("test:coal", Ok(10)),
                ("test:stick", Err(DataMapError::Undecodable)),
            ]
        );
        assert_eq!(Emc.entries(&maps).unwrap().len(), 2);
        let stone: Vec<_> = Hardness.entries(&maps).unwrap().collect();
        assert_eq!(stone, [("test:stone", Ok(3))]);
        assert!(matches!(
            Unregistered.entries(&maps),
            Err(DataMapError::UnknownType)
        ));
        assert!(matches!(Emc.entries(&Bare), Err(DataMapError::Unavailable)));
    }

    /// A map no mod registered.
    struct Unregistered;
    impl DataMap for Unregistered {
        type Entry = ItemKey;
        type Value = i64;
        fn id(&self) -> &str {
            "test:unregistered"
        }
        fn decode(&self, value: &Tag) -> Option<i64> {
            number(value)
        }
    }

    #[test]
    fn a_read_decodes_the_value_and_tells_no_value_from_a_refusal() {
        let maps = Maps::new();
        assert_eq!(ItemKey(0).data(&maps, &Emc), Ok(Some(10)));
        assert_eq!(BlockKey(0).data(&maps, &Hardness), Ok(Some(3)));
        assert_eq!(ItemKey(2).data(&maps, &Emc), Ok(None));
        assert_eq!(BlockKey(1).data(&maps, &Hardness), Ok(None));
        assert_eq!(ItemKey(1).data(&maps, &Emc), Err(DataMapError::Undecodable));
        assert_eq!(ItemKey(3).data(&maps, &Emc), Err(DataMapError::InvalidKey));
        assert_eq!(
            ItemKey(0).data(&maps, &Unregistered),
            Err(DataMapError::UnknownType)
        );
        assert_eq!(ItemKey(0).data(&Bare, &Emc), Err(DataMapError::Unavailable));
        assert_eq!(
            BlockKey(0).data(&Bare, &Hardness),
            Err(DataMapError::Unavailable)
        );
    }

    #[test]
    fn a_read_by_name_reaches_the_whole_map() {
        let maps = Maps::new();
        let (value, entries) = {
            let registry = String::from("minecraft:block");
            let entry = String::from("test:stone");
            let map = String::from("test:hardness");
            (
                data_map_value(&maps, &registry, &entry, &map),
                data_map_entries(&maps, &registry, &map).unwrap(),
            )
        };
        assert_eq!(value, Ok(Some(&Tag::Long(3))));
        assert_eq!(entries, &[("test:stone".to_owned(), Tag::Long(3))]);
        assert_eq!(
            data_map_entries(&Bare, "minecraft:block", "test:hardness"),
            Err(DataMapError::Unavailable)
        );
    }

    #[test]
    fn panic_poison_keys_by_registry_and_map_id() {
        struct EmptyHooks;
        impl crate::Hooks for EmptyHooks {
            fn subscribed(&self) -> &'static [Option<crate::HookId>] {
                &[]
            }
        }

        let previous = crate::runtime::TEST_MODS.get();
        let _ = crate::runtime::install(Arc::from([crate::runtime::ModEntry::new(
            "poison_test",
            Box::new(EmptyHooks),
        )]));

        let item_reg = Identifier::parse_namespaced("minecraft:item").unwrap();
        let block_reg = Identifier::parse_namespaced("minecraft:block").unwrap();
        let shared_id = Identifier::parse_namespaced("poison_test:shared").unwrap();
        let entry = Identifier::parse_namespaced("minecraft:stone").unwrap();

        let item_map = RegisteredDataMap::from_raw(
            "poison_test",
            item_reg,
            shared_id.clone(),
            RawDataMap::new("minecraft:item", "poison_test:shared")
                .merge(|_, _, _, _| panic!("boom merge"))
                .remove_partial(|_, _, _, _| panic!("boom remove")),
        );
        let block_map = RegisteredDataMap::from_raw(
            "poison_test",
            block_reg,
            shared_id,
            RawDataMap::new("minecraft:block", "poison_test:shared")
                .merge(|_, _, existing, incoming| match (existing, incoming) {
                    (Tag::Int(a), Tag::Int(b)) => Ok(Tag::Int(a + b)),
                    _ => Ok(incoming.clone()),
                })
                .remove_partial(|_, _, existing, _| Ok(Some(existing.clone()))),
        );

        let merge_err = item_map
            .merge(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
            .unwrap_err();
        assert!(merge_err.contains("minecraft:item") && merge_err.contains("poison_test:shared"));
        assert!(
            item_map
                .merge(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
                .is_err()
        );

        // Same owner and map id on another registry stays enabled.
        assert_eq!(
            block_map.merge(&NoTags, &entry, &Tag::Int(3), &Tag::Int(4)),
            Ok(Tag::Int(7))
        );

        let remove_err = item_map
            .remove_partial(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
            .unwrap_err();
        assert!(remove_err.contains("minecraft:item") && remove_err.contains("poison_test:shared"));
        assert!(
            item_map
                .remove_partial(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
                .is_err()
        );
        assert_eq!(
            block_map.remove_partial(&NoTags, &entry, &Tag::Int(9), &Tag::Int(1)),
            Ok(Some(Tag::Int(9)))
        );

        crate::runtime::TEST_MODS.set(previous);
    }

    #[test]
    fn disabled_owner_skips_callbacks_without_poisoning_and_resumes_when_reenabled() {
        use std::sync::atomic::AtomicUsize;

        struct EmptyHooks;
        impl crate::Hooks for EmptyHooks {
            fn subscribed(&self) -> &'static [Option<crate::HookId>] {
                &[]
            }
        }

        let previous = crate::runtime::TEST_MODS.get();
        let _ = crate::runtime::install(Arc::from([crate::runtime::ModEntry::new(
            "toggle_mod",
            Box::new(EmptyHooks),
        )]));

        let merge_calls = Arc::new(AtomicUsize::new(0));
        let remove_calls = Arc::new(AtomicUsize::new(0));
        let project_calls = Arc::new(AtomicUsize::new(0));
        let m_calls = merge_calls.clone();
        let r_calls = remove_calls.clone();
        let p_calls = project_calls.clone();

        let map = RegisteredDataMap::from_raw(
            "toggle_mod",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("toggle_mod:weights").unwrap(),
            RawDataMap::new("minecraft:item", "toggle_mod:weights")
                .network_value(move |tag| {
                    p_calls.fetch_add(1, Ordering::Relaxed);
                    Some(tag.clone())
                })
                .merge(move |_, _, existing, incoming| {
                    m_calls.fetch_add(1, Ordering::Relaxed);
                    match (existing, incoming) {
                        (Tag::Int(a), Tag::Int(b)) => Ok(Tag::Int(a + b)),
                        _ => Ok(incoming.clone()),
                    }
                })
                .remove_partial(move |_, _, existing, _| {
                    r_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(Some(existing.clone()))
                }),
        );
        let entry = Identifier::parse_namespaced("minecraft:coal").unwrap();

        // Off: callbacks do not run, projection omits, and nothing is poisoned.
        assert!(crate::runtime::set_mod_enabled("toggle_mod", false));
        let merge_err = map
            .merge(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
            .unwrap_err();
        assert!(merge_err.contains("disabled"), "got {merge_err}");
        let remove_err = map
            .remove_partial(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2))
            .unwrap_err();
        assert!(remove_err.contains("disabled"), "got {remove_err}");
        assert_eq!(
            map.project_network_value("minecraft:coal", &Tag::Int(5)),
            None
        );
        assert_eq!(merge_calls.load(Ordering::Relaxed), 0);
        assert_eq!(remove_calls.load(Ordering::Relaxed), 0);
        assert_eq!(project_calls.load(Ordering::Relaxed), 0);
        assert!(crate::runtime::take_hook_panics().is_empty());

        // On: the same descriptor resumes merging, removing, and projecting.
        assert!(crate::runtime::set_mod_enabled("toggle_mod", true));
        assert_eq!(
            map.merge(&NoTags, &entry, &Tag::Int(1), &Tag::Int(2)),
            Ok(Tag::Int(3))
        );
        assert_eq!(
            map.remove_partial(&NoTags, &entry, &Tag::Int(3), &Tag::Int(1)),
            Ok(Some(Tag::Int(3)))
        );
        assert_eq!(
            map.project_network_value("minecraft:coal", &Tag::Int(5)),
            Some(Tag::Int(5))
        );
        assert_eq!(merge_calls.load(Ordering::Relaxed), 1);
        assert_eq!(remove_calls.load(Ordering::Relaxed), 1);
        assert_eq!(project_calls.load(Ordering::Relaxed), 1);
        assert!(crate::runtime::take_hook_panics().is_empty());

        crate::runtime::TEST_MODS.set(previous);
    }

    /// Exercises 5 typed key types (`EntityTypeKey`, `BiomeKey`, `ProfessionKey`, `GameEventKey`,
    /// `ItemKey`) across 7 built-in NeoForge data maps using mock backends; production
    /// `ResolvedProfessions` validation through `ReloadContext` is tested in `server_reload_tests`.
    #[test]
    fn builtin_typed_key_queries_and_profession_key_validation() {
        use crate::{BiomeKeyError, GameEventKey, GameEventKeyError};

        struct Builtins {
            biomes: crate::world::biome_key::BiomeKeys,
            professions: Option<Vec<&'static str>>,
            entries: std::collections::BTreeMap<(&'static str, &'static str, &'static str), Tag>,
        }
        impl Builtins {
            fn new() -> Self {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    (
                        "minecraft:entity_type",
                        "neoforge:acceptable_villager_distances",
                        "minecraft:zombie",
                    ),
                    Tag::compound([("acceptable_villager_distance", Tag::Float(8.0f32.to_bits()))]),
                );
                entries.insert(
                    (
                        "minecraft:entity_type",
                        "neoforge:parrot_imitations",
                        "minecraft:zombie",
                    ),
                    Tag::compound([(
                        "sound",
                        Tag::String("minecraft:entity.parrot.imitate.zombie".into()),
                    )]),
                );
                entries.insert(
                    (
                        "minecraft:entity_type",
                        "neoforge:monster_room_mobs",
                        "minecraft:zombie",
                    ),
                    Tag::Int(200),
                );
                entries.insert(
                    (
                        "minecraft:worldgen/biome",
                        "neoforge:villager_types",
                        "minecraft:desert",
                    ),
                    Tag::compound([("villager_type", Tag::String("minecraft:desert".into()))]),
                );
                entries.insert(
                    (
                        "minecraft:villager_profession",
                        "neoforge:raid_hero_gifts",
                        "minecraft:farmer",
                    ),
                    Tag::compound([(
                        "loot_table",
                        Tag::String("minecraft:gameplay/hero_of_the_village/farmer_gift".into()),
                    )]),
                );
                entries.insert(
                    (
                        "minecraft:game_event",
                        "neoforge:vibration_frequencies",
                        "minecraft:step",
                    ),
                    Tag::compound([("frequency", Tag::Int(1))]),
                );
                entries.insert(
                    (
                        "minecraft:item",
                        "neoforge:villager_compostables",
                        "minecraft:wheat_seeds",
                    ),
                    Tag::compound([("can_villager_compost", Tag::Byte(1))]),
                );
                Self {
                    biomes: crate::world::biome_key::BiomeKeys::new(
                        1,
                        [BiomeKey::parse("minecraft:desert").unwrap()],
                    ),
                    professions: Some(vec!["minecraft:farmer", "test:smith"]),
                    entries,
                }
            }
        }
        impl crate::host::data_maps::DataMapsBackend for Builtins {
            fn data_map_value(
                &self,
                registry: &str,
                entry: &str,
                map: &str,
            ) -> Result<Option<&Tag>, DataMapError> {
                Ok(self.entries.iter().find_map(|((r, m, e), tag)| {
                    (*r == registry && *m == map && *e == entry).then_some(tag)
                }))
            }
            fn data_map_entries(&self, _: &str, _: &str) -> Result<&[(String, Tag)], DataMapError> {
                Ok(&[])
            }
        }
        impl crate::host::keys::KeysBackend for Builtins {
            fn item_key_id(&self, key: ItemKey) -> Option<&str> {
                (key.0 == 0).then_some("minecraft:wheat_seeds")
            }
            fn entity_type_key_id(&self, key: EntityTypeKey) -> Option<RegistryName> {
                (key.0 == 0).then_some(RegistryName::from_static("minecraft:zombie"))
            }
            fn game_event_key_id(
                &self,
                key: GameEventKey,
            ) -> Result<RegistryName, GameEventKeyError> {
                if key.0 == 0 {
                    Ok(RegistryName::from_static("minecraft:step"))
                } else {
                    Err(GameEventKeyError::InvalidKey)
                }
            }
            fn biome_view(&self, key: &BiomeKey) -> Result<BiomeView<'_>, BiomeKeyError> {
                self.biomes.view_key(key)
            }
            fn biome_view_id(&self, view: BiomeView<'_>) -> Result<&str, BiomeKeyError> {
                self.biomes.id(view)
            }
            fn profession_key_id(&self, key: &ProfessionKey) -> Result<&str, DataMapError> {
                let table = self
                    .professions
                    .as_deref()
                    .ok_or(DataMapError::Unavailable)?;
                let id = key.0.to_string();
                table
                    .iter()
                    .copied()
                    .find(|known| *known == id)
                    .ok_or(DataMapError::InvalidKey)
            }
        }
        impl Host for Builtins {
            fn backend(&self) -> Option<crate::BackendRef<'_>> {
                Some(crate::BackendRef::of(self))
            }
        }
        crate::impl_host_areas!(Builtins);
        crate::impl_backend_areas!(Builtins, except(data_maps, keys));
        impl Backend for Builtins {}

        macro_rules! field_map {
            ($name:ident, $entry:ty, $id:literal, $out:ty, $decode:expr) => {
                struct $name;
                impl DataMap for $name {
                    type Entry = $entry;
                    type Value = $out;
                    fn id(&self) -> &str {
                        $id
                    }
                    fn decode(&self, value: &Tag) -> Option<$out> {
                        ($decode)(value)
                    }
                }
            };
        }
        field_map!(
            VillagerDistances,
            EntityTypeKey,
            "neoforge:acceptable_villager_distances",
            f32,
            |v: &Tag| match v.get("acceptable_villager_distance") {
                Some(Tag::Float(bits)) => Some(f32::from_bits(*bits)),
                _ => None,
            }
        );
        field_map!(
            ParrotImitations,
            EntityTypeKey,
            "neoforge:parrot_imitations",
            String,
            |v: &Tag| match v.get("sound") {
                Some(Tag::String(s)) => s.to_string().ok(),
                _ => None,
            }
        );
        field_map!(
            MonsterRoomMobsMap,
            EntityTypeKey,
            "neoforge:monster_room_mobs",
            i32,
            |v: &Tag| match v {
                Tag::Int(w) => Some(*w),
                _ => None,
            }
        );
        field_map!(
            VillagerTypes,
            BiomeKey,
            "neoforge:villager_types",
            String,
            |v: &Tag| match v.get("villager_type") {
                Some(Tag::String(s)) => s.to_string().ok(),
                _ => None,
            }
        );
        field_map!(
            RaidHeroGifts,
            ProfessionKey,
            "neoforge:raid_hero_gifts",
            String,
            |v: &Tag| match v.get("loot_table") {
                Some(Tag::String(s)) => s.to_string().ok(),
                _ => None,
            }
        );
        field_map!(
            VibrationFrequencies,
            GameEventKey,
            "neoforge:vibration_frequencies",
            i32,
            |v: &Tag| match v.get("frequency") {
                Some(Tag::Int(n)) => Some(*n),
                _ => None,
            }
        );
        field_map!(
            VillagerCompostables,
            ItemKey,
            "neoforge:villager_compostables",
            bool,
            |v: &Tag| match v.get("can_villager_compost") {
                Some(Tag::Byte(b)) => Some(*b != 0),
                _ => None,
            }
        );

        let mut host = Builtins::new();
        assert_eq!(
            EntityTypeKey(0).data(&host, &VillagerDistances),
            Ok(Some(8.0))
        );
        assert_eq!(
            EntityTypeKey(0).data(&host, &ParrotImitations),
            Ok(Some("minecraft:entity.parrot.imitate.zombie".into()))
        );
        assert_eq!(
            EntityTypeKey(0).data(&host, &MonsterRoomMobsMap),
            Ok(Some(200))
        );
        let desert = BiomeKey::parse("minecraft:desert").unwrap();
        assert_eq!(
            desert.data(&host, &VillagerTypes),
            Ok(Some("minecraft:desert".into()))
        );
        let farmer = ProfessionKey(Identifier::parse("minecraft:farmer").unwrap());
        let smith = ProfessionKey(Identifier::parse("test:smith").unwrap());
        assert_eq!(
            farmer.data(&host, &RaidHeroGifts),
            Ok(Some(
                "minecraft:gameplay/hero_of_the_village/farmer_gift".into()
            ))
        );
        assert_eq!(smith.data(&host, &RaidHeroGifts), Ok(None));
        let unknown_profession = ProfessionKey(Identifier::parse("test:ghost").unwrap());
        assert_eq!(
            unknown_profession.data(&host, &RaidHeroGifts),
            Err(DataMapError::InvalidKey)
        );
        // Reload dropping `test:smith` invalidates the dropped profession key while keeping `farmer`.
        host.professions = Some(vec!["minecraft:farmer"]);
        assert_eq!(
            smith.data(&host, &RaidHeroGifts),
            Err(DataMapError::InvalidKey)
        );
        assert_eq!(
            farmer.data(&host, &RaidHeroGifts),
            Ok(Some(
                "minecraft:gameplay/hero_of_the_village/farmer_gift".into()
            ))
        );
        // Pre-publication (backend present, no profession table installed) returns `Unavailable`.
        host.professions = None;
        assert_eq!(
            farmer.data(&host, &RaidHeroGifts),
            Err(DataMapError::Unavailable)
        );
        assert_eq!(
            farmer.data(&Bare, &RaidHeroGifts),
            Err(DataMapError::Unavailable)
        );
        assert_eq!(
            GameEventKey(0).data(&host, &VibrationFrequencies),
            Ok(Some(1))
        );
        assert_eq!(
            ItemKey(0).data(&host, &VillagerCompostables),
            Ok(Some(true))
        );
    }
}
