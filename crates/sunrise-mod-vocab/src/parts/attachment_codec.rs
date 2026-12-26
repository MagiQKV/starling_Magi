//! Attachment persistence and sync codecs and their read-only registry lookup context.
use crate::{
    AttachmentError, BlockEntityTypeKey, BlockKey, BlockMetadata, BlockState, Compound,
    DatapackEntry, DatapackReadError, EffectKey, EnchantmentKey, EntityTypeKey, FluidKey,
    GameEventKey, Holder, Identifier, ItemKey, MenuKey, RegistryEntry, RegistryName,
    RegistryReadError,
};
use std::{fmt, sync::Arc};
use sunrise_mod_runtime::attachments::{CodecContext as RawCodecContext, SharedCodecContext};

/// Engine-side block-state, dynamic, and datapack registry lookup backend for [`CodecContext`].
// hidden: engine-side read-only registry view, not part of the mod surface.
#[doc(hidden)]
pub trait CodecRegistryBackend: Send + Sync + 'static {
    /// Parse a canonical block-state string (`BlockStateParser.parseForBlock`) without block NBT.
    fn block_state_id(&self, name: &str) -> Option<BlockState>;

    /// Serialize `state` into its canonical block-state string (`BlockStateParser.serialize`).
    fn block_state_string(&self, state: BlockState) -> Option<String>;

    /// Resolve a canonical entry in this side's live registry.
    fn registry_entry(&self, registry: &str, id: &str) -> Option<RegistryEntry>;

    /// Visit the canonical entry IDs in this side's registry.
    fn visit_registry_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, RegistryReadError>;

    /// Visit borrowed entry IDs of a datapack registry in lexical order.
    fn visit_datapack_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, DatapackReadError>;

    /// Borrow a published datapack registry entry.
    fn datapack_read(
        &self,
        registry: &str,
        entry: &str,
        visit: &mut dyn FnMut(&DatapackEntry),
    ) -> Result<(), DatapackReadError>;
}

/// Read-only registry lookup context passed to [`AttachmentCodec`] and [`AttachmentSyncCodec`]
/// encoders and decoders.
///
/// Carries read-only registry lookups and nothing else: codecs cannot access the world, holders,
/// or mutable host state.
///
/// # Execution thread and registry stability
///
/// - **Server thread only for encoding:** Persistence encoding runs on the owning server thread
///   when a holder's attachments are snapshotted for saving (and during player clone/respawn),
///   never on a region-writer I/O worker thread. Sync encoding likewise runs on the server thread
///   before packets are handed to networking. Decoding runs lazily on the server (loading saved
///   disk data) or on the client (decoding synced attachment replicas) using that side's live
///   registries.
/// - **Fixed registries:** Registry keys are fixed for the lifetime of a server; `/reload`
///   changes only tags and reloadable data, never built-in registry keys.
/// - **Do not cache name-to-index maps across restarts:** Process-local keys such as [`BlockKey`],
///   [`ItemKey`], and [`BlockState`] hold process-local slots/ordinals that may differ across
///   restarts or mod sets. Attachment values `T` should hold typed keys or canonical identifiers
///   and serialize canonical names/properties through this context — never name-to-index maps
///   cached across restarts.
// no wire: read-only process-local registry lookup handle passed to attachment codecs.
// exhaustive: its field is private; only the engine constructs live contexts.
#[derive(Clone, Default)]
pub struct CodecContext {
    backend: Option<Arc<dyn CodecRegistryBackend>>,
}

impl fmt::Debug for CodecContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodecContext")
            .field("has_backend", &self.backend.is_some())
            .finish()
    }
}

impl CodecContext {
    /// A context with no engine registry backend. Built-in key tables resolved in the current
    /// process remain readable, while block-state string parsing/formatting and dynamic or
    /// datapack registry lookups return `None` / `Unavailable`; useful in unit tests.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Resolve a block by its full canonical registry name (`minecraft:stone`).
    pub fn block_key(&self, id: &str) -> Option<BlockKey> {
        crate::content::registry_keys::block_key(id)
    }

    /// Borrow the canonical registry name of `key`.
    pub fn block_key_id(&self, key: BlockKey) -> Option<&str> {
        crate::content::registry_keys::block_id(key)
    }

    /// Every block key in registry order.
    pub fn block_keys(&self) -> Vec<BlockKey> {
        crate::content::registry_keys::block_keys()
    }

    /// Parse a canonical block-state string (`minecraft:oak_stairs[facing=east]`, or `stone` for
    /// `minecraft:stone`) without block-entity NBT (`{...}`).
    pub fn block_state_id(&self, name: &str) -> Option<BlockState> {
        self.backend.as_ref()?.block_state_id(name)
    }

    /// Serialize `state` into its canonical block-state string (`BlockStateParser.serialize`).
    pub fn block_state_string(&self, state: BlockState) -> Option<String> {
        self.backend.as_ref()?.block_state_string(state)
    }

    /// The default state of `block` (`Block.defaultBlockState`).
    pub fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
        crate::content::registry_keys::block_definitions()?
            .default_state(block)
            .ok()
    }

    /// Shared immutable block metadata for property inspection and state construction.
    pub fn block_metadata(&self) -> Option<Arc<dyn BlockMetadata + Send + Sync>> {
        crate::content::registry_keys::block_definitions_shared()
            .map(|blocks| blocks as Arc<dyn BlockMetadata + Send + Sync>)
    }

    /// Resolve an item by its canonical identifier.
    pub fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
        crate::content::registry_keys::item_key_by_identifier(id)
    }

    /// Borrow the canonical registry name of `key`.
    pub fn item_key_id(&self, key: ItemKey) -> Option<&str> {
        crate::content::registry_keys::item_id(key)
    }

    /// Every item key in registry order.
    pub fn item_keys(&self) -> Vec<ItemKey> {
        crate::content::registry_keys::item_keys()
    }

    /// Resolve a fluid by canonical identifier (a bare name defaults to `minecraft:`).
    pub fn fluid_key(&self, id: &str) -> Option<FluidKey> {
        crate::content::registry_keys::fluid_key(id)
    }

    /// Borrow the canonical registry name of `key`.
    pub fn fluid_key_id(&self, key: FluidKey) -> Option<&str> {
        crate::content::registry_keys::fluid_id(key)
    }

    /// Resolve an entity type by identifier (a bare name defaults to `minecraft:`).
    pub fn entity_type_key(&self, id: &str) -> Option<EntityTypeKey> {
        crate::content::registry_keys::resolved_entity_type_key(id)
    }

    /// Pin the canonical registry name of `key`.
    pub fn entity_type_key_id(&self, key: EntityTypeKey) -> Option<RegistryName> {
        crate::content::registry_keys::entity_type_key_id(key)
    }

    /// Every entity-type key in registry order.
    pub fn entity_type_keys(&self) -> Vec<EntityTypeKey> {
        crate::content::registry_keys::entity_type_keys()
    }

    /// Resolve a block entity type by its full canonical registry name.
    pub fn block_entity_type_key(&self, id: &str) -> Option<BlockEntityTypeKey> {
        crate::content::registry_keys::block_entity_type_key(id)
    }

    /// Borrow the canonical registry name of `key`.
    pub fn block_entity_type_key_id(&self, key: BlockEntityTypeKey) -> Option<&str> {
        crate::content::registry_keys::block_entity_type_name(key)
    }

    /// Resolve a mob effect by its full canonical registry name.
    pub fn effect_key(&self, id: &str) -> Option<EffectKey> {
        crate::content::registry_keys::effect_key(id)
    }

    /// Borrow the canonical registry name of `key`.
    pub fn effect_key_id(&self, key: EffectKey) -> Option<&str> {
        crate::content::registry_keys::effect_id(key)
    }

    /// Resolve a loaded enchantment by its full canonical registry name.
    pub fn enchantment_key(&self, id: &str) -> Option<EnchantmentKey> {
        crate::content::registry_keys::enchantment_key(id)
    }

    /// Pin the canonical registry name of `key`.
    pub fn enchantment_key_id(&self, key: EnchantmentKey) -> Option<RegistryName> {
        crate::content::registry_keys::enchantment_key_id(key)
    }

    /// Every loaded enchantment key in registry order.
    pub fn enchantment_keys(&self) -> Vec<EnchantmentKey> {
        crate::content::registry_keys::enchantment_keys()
    }

    /// Resolve a startup game event by its exact canonical registry name.
    pub fn game_event_key(&self, id: &str) -> Option<GameEventKey> {
        crate::content::registry_keys::game_event_key(id)
    }

    /// Pin the canonical registry name of `key`.
    pub fn game_event_key_id(&self, key: GameEventKey) -> Option<RegistryName> {
        crate::content::registry_keys::game_event_key_id(key)
    }

    /// Pin the canonical registry name of `key`.
    pub fn menu_key_id(&self, key: MenuKey) -> Option<RegistryName> {
        crate::content::registry_keys::menu_key_id(key)
    }

    /// Every built-in menu key in registry order.
    pub fn menu_keys(&self) -> Vec<MenuKey> {
        crate::content::registry_keys::menu_keys()
    }

    /// Resolve a canonical entry in this side's live registry.
    pub fn registry_entry(&self, registry: &str, id: &str) -> Option<RegistryEntry> {
        self.backend.as_ref()?.registry_entry(registry, id)
    }

    /// Visit the canonical entry IDs in this side's live registry.
    pub fn visit_registry_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, RegistryReadError> {
        match &self.backend {
            Some(backend) => backend.visit_registry_entries(registry, visit),
            None => Err(RegistryReadError::Unavailable),
        }
    }

    /// Visit borrowed entry IDs of a datapack registry in lexical order.
    pub fn visit_datapack_entries(
        &self,
        registry: &str,
        visit: &mut dyn FnMut(&str) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, DatapackReadError> {
        match &self.backend {
            Some(backend) => backend.visit_datapack_entries(registry, visit),
            None => Err(DatapackReadError::Unavailable),
        }
    }

    /// Borrow a published entry of a datapack registry.
    pub fn datapack_read(
        &self,
        registry: &str,
        entry: &str,
        visit: &mut dyn FnMut(&DatapackEntry),
    ) -> Result<(), DatapackReadError> {
        match &self.backend {
            Some(backend) => backend.datapack_read(registry, entry, visit),
            None => Err(DatapackReadError::Unavailable),
        }
    }
}

const EMPTY_CODEC_CONTEXT: CodecContext = CodecContext { backend: None };

pub(crate) fn codec_context_from_raw<'a>(ctx: RawCodecContext<'a>) -> &'a CodecContext {
    ctx.downcast_ref::<CodecContext>()
        .unwrap_or(&EMPTY_CODEC_CONTEXT)
}

/// Build an owned runtime carrier wrapping a [`CodecContext`].
// hidden: engine-side codec context construction; not part of the mod surface.
#[doc(hidden)]
pub fn shared_codec_context(backend: Option<Arc<dyn CodecRegistryBackend>>) -> SharedCodecContext {
    SharedCodecContext::new(Arc::new(CodecContext { backend }))
}

/// Log a save-time attachment encode failure at `error` level naming the mod, attachment, and
/// holder. The caller skips only that attachment key without a last-good fallback.
// hidden: engine-side save-time failure reporter; not part of the mod surface.
#[doc(hidden)]
pub fn report_attachment_save_error(
    holder: Holder,
    owner: &str,
    namespace: &str,
    name: &str,
    error: AttachmentError,
) {
    let owner = if owner.is_empty() { "unknown" } else { owner };
    log::error!(
        "mod {owner} attachment {namespace}:{name} failed to encode at save on {holder:?}: {error:?}; skipping key"
    );
}

/// Log a player-clone attachment encode failure at `error` level naming the mod, attachment, and
/// holder. The caller skips only that attachment key without failing the clone.
// hidden: engine-side player-clone failure reporter; not part of the mod surface.
#[doc(hidden)]
pub fn report_attachment_clone_error(
    holder: Holder,
    owner: &str,
    namespace: &str,
    name: &str,
    error: AttachmentError,
) {
    let owner = if owner.is_empty() { "unknown" } else { owner };
    log::error!(
        "mod {owner} attachment {namespace}:{name} failed to encode on player clone ({holder:?}): {error:?}; skipping key"
    );
}

/// Persistence codec for a typed attachment ([`AttachmentDescriptor::serialize`](crate::AttachmentDescriptor::serialize)).
///
/// `encode` runs on the owning server thread when a holder's attachments are snapshotted for
/// saving (and when copying persistent attachments across player clone/respawn), never on
/// [`AttachmentKey::set`](crate::AttachmentKey::set) and never on a region-writer I/O worker
/// thread. Return `Ok(Some(tag))` to persist `tag`, `Ok(None)` to omit (and remove any previously
/// saved entry for) this attachment key, or `Err(error)` to report a save-time failure (logged at
/// `error` level with the mod, attachment, and holder; that key is skipped with no last-good
/// fallback while sibling keys and the holder still save).
///
/// `decode` runs lazily on the first typed read of a saved entry.
// no wire: holds function pointers for attachment persistence serialization; never crosses the wire.
// exhaustive: mods construct codecs as a struct literal of its encode and decode function pointers.
pub struct AttachmentCodec<T> {
    /// Serialize a live value into an NBT compound for disk storage, or return `Ok(None)` to
    /// omit the key from the saved compound.
    pub encode: fn(&T, &CodecContext) -> Result<Option<Compound>, AttachmentError>,
    /// Deserialize a saved NBT compound back into a live value.
    pub decode: fn(&Compound, &CodecContext) -> Result<T, AttachmentError>,
}

impl<T> AttachmentCodec<T> {
    /// A codec from its encode and decode function pointers.
    pub const fn new(
        encode: fn(&T, &CodecContext) -> Result<Option<Compound>, AttachmentError>,
        decode: fn(&Compound, &CodecContext) -> Result<T, AttachmentError>,
    ) -> Self {
        Self { encode, decode }
    }
}

impl<T> Clone for AttachmentCodec<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for AttachmentCodec<T> {}

impl<T> fmt::Debug for AttachmentCodec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachmentCodec")
            .field("type", &std::any::type_name::<T>())
            .finish()
    }
}

/// Client-synchronization codec for a typed attachment
/// ([`AttachmentDescriptor::sync`](crate::AttachmentDescriptor::sync)).
///
/// `encode` receives `initial == true` when projecting a full tracking snapshot for a newly
/// tracking client, and `initial == false` for incremental updates after `set` or `sync_data`.
/// Return `Ok(Some(tag))` to send `tag` or `Ok(None)` to skip sending this entry.
///
/// `decode` runs lazily on the client on the first typed read of a synced entry.
// no wire: holds function pointers for attachment sync serialization; never crosses the wire.
// exhaustive: mods construct sync codecs as a struct literal of its encode and decode function pointers.
pub struct AttachmentSyncCodec<T> {
    /// Serialize a live value into an NBT compound for client sync, or return `Ok(None)` to skip
    /// sending. `initial` is `true` for initial tracking snapshots and `false` for incremental
    /// updates.
    pub encode: fn(&T, &CodecContext, bool) -> Result<Option<Compound>, AttachmentError>,
    /// Deserialize a synced NBT compound on the client.
    pub decode: fn(&Compound, &CodecContext) -> Result<T, AttachmentError>,
}

impl<T> AttachmentSyncCodec<T> {
    /// A sync codec from its encode and decode function pointers.
    pub const fn new(
        encode: fn(&T, &CodecContext, bool) -> Result<Option<Compound>, AttachmentError>,
        decode: fn(&Compound, &CodecContext) -> Result<T, AttachmentError>,
    ) -> Self {
        Self { encode, decode }
    }
}

impl<T> Clone for AttachmentSyncCodec<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for AttachmentSyncCodec<T> {}

impl<T> fmt::Debug for AttachmentSyncCodec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachmentSyncCodec")
            .field("type", &std::any::type_name::<T>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_context_traits<T: 'static + Send + Sync + Clone>() {}

    #[test]
    fn codec_context_is_static_send_sync_clone_and_codecs_are_copy_for_non_clone_t() {
        assert_context_traits::<CodecContext>();
        struct NotClone(i32);
        let disk = AttachmentCodec {
            encode: |value: &NotClone, _| Ok(Some([("v".into(), crate::Tag::Int(value.0))].into())),
            decode: |_, _| Ok(NotClone(0)),
        };
        let sync = AttachmentSyncCodec {
            encode: |value: &NotClone, _, initial| {
                Ok(initial.then(|| [("v".into(), crate::Tag::Int(value.0))].into()))
            },
            decode: |_, _| Ok(NotClone(0)),
        };
        let disk_copy = disk;
        let sync_copy = sync;
        let _ = (disk, disk_copy, sync, sync_copy);
    }
}
