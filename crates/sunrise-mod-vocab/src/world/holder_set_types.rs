//! Mod-registered custom holder set kinds (`neoforge:holder_set_type`,
//! NeoForge's `HolderSetType` / `ICustomHolderSet`).
//!
//! A mod registers a [`HolderSetKind`] during [`Hooks::register`](crate::Hooks::register) via
//! [`Registrar::register_holder_set_type`](crate::Registrar::register_holder_set_type). Any mod or
//! datapack can then write `{"type": "<ns>:<name>", ...}` wherever Sunrise reads a holder set.
use crate::{
    DatapackValue, Identifier,
    callback_owner::{CallbackOwner, CallbackValue},
    wire::Wire,
    world::custom_registries::RegistryDirectory,
};
use std::{any::Any, fmt, sync::Arc};

/// Canonical registry ID for holder set kinds (`NeoForgeRegistries.Keys.HOLDER_SET_TYPES`).
pub const HOLDER_SET_TYPES_REGISTRY: &str = "neoforge:holder_set_type";

/// Built-in NeoForge holder set kind IDs in fixed registry order (`0..4`).
pub const BUILTIN_HOLDER_SET_TYPES: &[&str] = &[
    "neoforge:any",
    "neoforge:and",
    "neoforge:or",
    "neoforge:not",
];

/// Whether `id` is one of the built-in `neoforge:*` holder set kinds.
pub fn is_builtin_holder_set_type(id: &Identifier) -> bool {
    BUILTIN_HOLDER_SET_TYPES.contains(&id.as_str())
}

/// Invalid arguments, unknown registry/tag, or refusal from a custom holder set kind.
// exhaustive: mods construct this error with a diagnostic message.
#[derive(Clone, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
pub struct HolderSetError {
    /// Optional JSON/data field name that caused the refusal.
    pub field: Option<String>,
    /// Human-readable diagnostic included in the owning file's load error.
    pub message: String,
}

impl HolderSetError {
    /// A refusal with `message` as its diagnostic.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            field: None,
            message: message.into(),
        }
    }

    /// A refusal naming the offending `field` and `message`.
    pub fn field(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: Some(field.into()),
            message: message.into(),
        }
    }
}

impl fmt::Display for HolderSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{field}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for HolderSetError {}

/// Read-only view of the target registry and its bound tags during holder-set binding.
///
/// Draws no random and performs no world or host mutation.
pub trait HolderSetLookup {
    /// Canonical registry key (e.g. `minecraft:item`, `minecraft:worldgen/biome`,
    /// `minecraft:block`).
    fn registry(&self) -> &Identifier;

    /// Every entry ID in this registry, in registry order.
    /// Returns `Err` when the registry universe is unavailable at this load site.
    fn entries(&self) -> Result<Vec<Identifier>, HolderSetError>;

    /// Whether `id` exists in this registry.
    fn contains_entry(&self, id: &Identifier) -> bool;

    /// Bound members of `#tag` in tag order.
    ///
    /// A defined empty tag succeeds with an empty `Vec`. An undefined tag returns `Err`
    /// (`Missing tag: '...' in '...'`, matching vanilla `HolderSetCodec.lookupTag`).
    fn tag(&self, tag: &Identifier) -> Result<Vec<Identifier>, HolderSetError>;

    /// Resolve a nested holder set operand (entry ID, `#tag`, direct list, `neoforge:*`, or any
    /// registered mod kind) in the same registry through the same decoder as a top-level set.
    fn resolve_nested(&self, value: &DatapackValue) -> Result<Vec<Identifier>, HolderSetError>;
}

/// A mod-registered holder set kind in `neoforge:holder_set_type`.
///
/// Register once during [`Hooks::register`](crate::Hooks::register) via
/// [`Registrar::register_holder_set_type`](crate::Registrar::register_holder_set_type).
///
/// Data input uses [`DatapackValue`] (a `DatapackValue::Map` of the object's fields excluding
/// `"type"`) and network stream transport uses [`Wire`] on [`Self::Config`].
pub trait HolderSetKind: Send + Sync + 'static {
    /// Typed configuration decoded from data and carried over [`Wire`] in holder-set stream codecs.
    type Config: Wire + Send + Sync + 'static;

    /// Decode [`Self::Config`] from the data object's fields (excluding `"type"`).
    fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError>;

    /// Compute the set's member keys for `lookup.registry()`.
    ///
    /// The engine validates every returned key against `lookup` and deduplicates preserving
    /// first-occurrence order. An empty `Vec` is a valid empty set.
    fn resolve(
        &self,
        config: &Self::Config,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<Identifier>, HolderSetError>;
}

/// Object-safe internal wrapper over a typed [`HolderSetKind`].
///
/// Engine plumbing only: exposed via `__private`, never re-exported from `mod_api`.
// hidden: the engine's object-safe wrapper over a typed kind, not a mod-facing type.
#[doc(hidden)]
pub trait ErasedHolderSetKind: Send + Sync + 'static {
    fn resolve_data(
        &self,
        data: &DatapackValue,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<Identifier>, HolderSetError>;
}

pub(crate) struct TypedHolderSetKind<K: HolderSetKind>(pub(crate) K);

impl<K: HolderSetKind> ErasedHolderSetKind for TypedHolderSetKind<K> {
    fn resolve_data(
        &self,
        data: &DatapackValue,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<Identifier>, HolderSetError> {
        let config = self.0.decode(data)?;
        self.0.resolve(&config, lookup)
    }
}

/// Startup-validated, panic-isolated custom holder set kind held by an
/// [`Installed`](crate::parts::Installed) epoch.
///
/// Engine plumbing only: exposed via `__private`, never re-exported from `mod_api`.
// no wire: engine-internal frozen registration holding mod callback.
// exhaustive: constructed only after startup validation.
#[derive(Clone)]
pub struct RegisteredHolderSetKind {
    /// Canonical namespaced kind identifier.
    pub id: Identifier,
    /// Owning mod ID.
    pub owner_mod: &'static str,
    kind: Arc<CallbackValue<Arc<dyn ErasedHolderSetKind>>>,
}

impl RegisteredHolderSetKind {
    /// Wrap a validated kind in its owning mod's [`CallbackOwner`].
    pub fn new(
        id: Identifier,
        owner_mod: &'static str,
        callback_owner: CallbackOwner,
        kind: Arc<dyn ErasedHolderSetKind>,
    ) -> Self {
        let wrapped = CallbackValue::new(
            callback_owner,
            "holder set type",
            "holder_set_type_drop",
            kind,
        );
        Self {
            id,
            owner_mod,
            kind: Arc::new(wrapped),
        }
    }

    /// Decode `data` and resolve members under the kind's panic fence.
    pub fn resolve_data(
        &self,
        data: &DatapackValue,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<Identifier>, HolderSetError> {
        let owner = self.kind.owner();
        owner
            .call("holder set type", "holder_set_resolve", || {
                self.kind.value().resolve_data(data, lookup)
            })
            .map_err(HolderSetError::new)?
    }
}

impl fmt::Debug for RegisteredHolderSetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredHolderSetKind")
            .field("id", &self.id)
            .field("owner_mod", &self.owner_mod)
            .finish()
    }
}

/// Built-in synced registry directory for `neoforge:holder_set_type` (`sync(true)`),
/// exposing the 4 built-in `neoforge:*` kinds followed by all mod-registered kinds.
///
/// Engine plumbing only: exposed via `__private`, never re-exported from `mod_api`.
// hidden: the engine's synced registry directory, not a mod-facing type.
// exhaustive: its entries are private; only the engine builds one.
#[doc(hidden)]
pub struct HolderSetTypeDirectory {
    entries: Vec<Identifier>,
}

impl HolderSetTypeDirectory {
    /// Build the directory for the built-in kinds plus `mod_kinds`.
    pub fn new(mod_kinds: &[RegisteredHolderSetKind]) -> Self {
        let mut entries: Vec<Identifier> = BUILTIN_HOLDER_SET_TYPES
            .iter()
            .map(|id| Identifier::parse_namespaced(id).expect("built-in holder set type id"))
            .collect();
        entries.extend(mod_kinds.iter().map(|kind| kind.id.clone()));
        Self { entries }
    }

    /// Built-in-only directory (used when no mods are installed).
    pub fn builtins_only() -> Self {
        Self::new(&[])
    }
}

impl RegistryDirectory for HolderSetTypeDirectory {
    fn id(&self) -> &str {
        HOLDER_SET_TYPES_REGISTRY
    }

    fn sync(&self) -> bool {
        true
    }

    fn entry_ids(&self) -> &[Identifier] {
        &self.entries
    }

    fn contains_id(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.as_str() == id)
    }

    fn tag_directory(&self) -> &str {
        "neoforge/holder_set_type"
    }

    fn as_any(&self) -> &(dyn Any + Send + Sync) {
        self
    }
}
