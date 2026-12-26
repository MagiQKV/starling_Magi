//! Registration and lookup plumbing for mod-declared holder set kinds
//! (`neoforge:holder_set_type`).
use super::*;
use crate::world::custom_registries::RegistryDirectory;
use crate::world::holder_set_types::{
    ErasedHolderSetKind, HolderSetKind, HolderSetTypeDirectory, RegisteredHolderSetKind,
    TypedHolderSetKind,
};

/// Object-safe low-level registrar trait for custom holder set kinds.
/// Mods call [`Registrar::register_holder_set_type`] instead.
// hidden: typed helpers live on `dyn Registrar`; this object-safe layer is internal plumbing.
#[doc(hidden)]
pub trait HolderSetTypesRegistrar {
    /// Register one erased custom holder set kind under `id`.
    fn register_holder_set_type_erased(
        &mut self,
        id: &crate::Identifier,
        kind: Arc<dyn ErasedHolderSetKind>,
    );
}

impl dyn Registrar + '_ {
    /// Register a custom holder set kind in `neoforge:holder_set_type` before data loads.
    ///
    /// Rules enforced at startup (failing load naming the mod and ID):
    /// - `id` must belong to a namespace owned by the registering mod (never `minecraft:` or
    ///   `neoforge:`).
    /// - Built-in IDs (`neoforge:any`, `neoforge:and`, `neoforge:or`, `neoforge:not`) are reserved.
    /// - Duplicate IDs across mods are refused naming both mods.
    /// - `side = "server"` packages cannot register into synced `neoforge:holder_set_type`.
    pub fn register_holder_set_type<K: HolderSetKind>(&mut self, id: &crate::Identifier, kind: K) {
        self.register_holder_set_type_erased(id, Arc::new(TypedHolderSetKind(kind)));
    }
}

/// All startup-frozen custom holder set kinds in the current installed epoch (`TEST_PARTS`
/// first, then the process-wide `INSTALLED`).
pub fn installed_holder_set_types() -> &'static [RegisteredHolderSetKind] {
    installed().map_or(&[], |installed| &installed.holder_set_types)
}

/// Frozen `neoforge:holder_set_type` registry directory for the current installed epoch
/// (always includes the 4 built-in `neoforge:*` kinds followed by any mod-registered kinds).
pub fn holder_set_type_directory() -> Arc<dyn RegistryDirectory> {
    if let Some(dir) = installed().and_then(|installed| installed.holder_set_type_directory.clone())
    {
        return dir;
    }
    Arc::new(HolderSetTypeDirectory::builtins_only())
}
