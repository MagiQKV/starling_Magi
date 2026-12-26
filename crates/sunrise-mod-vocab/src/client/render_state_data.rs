//! Typed render-state data attached after vanilla extraction and read during host-less
//! submission (NeoForge's `RegisterRenderStateModifiersEvent` and `ContextKey<T>`).
use crate::{ClientHost, EntityRef, EntityRenderState, Identifier, LayerTarget};
use std::{
    any::{Any, TypeId},
    cmp::Ordering as CmpOrdering,
    collections::BTreeMap,
    fmt,
    marker::PhantomData,
    sync::Arc,
};

#[derive(Clone)]
struct KeyToken {
    token: Arc<Identifier>,
    type_id: TypeId,
}

impl KeyToken {
    fn sort_key(&self) -> (usize, TypeId) {
        (Arc::as_ptr(&self.token) as usize, self.type_id)
    }
}

impl PartialEq for KeyToken {
    fn eq(&self, other: &Self) -> bool {
        self.sort_key() == other.sort_key()
    }
}

impl Eq for KeyToken {}

impl PartialOrd for KeyToken {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for KeyToken {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.sort_key().cmp(&other.sort_key())
    }
}

// no wire: process-local typed key for render-state data.
/// A typed key for data attached to an [`EntityRenderState`] during extraction and read during
/// host-less rendering (`EntityRenderer::submit` or `EntityRenderLayer::submit`).
///
/// Mirrors NeoForge's `ContextKey<T>` with per-instance identity: each [`RenderDataKey::new`]
/// allocates a distinct key identity (combining the key's allocation identity and `TypeId`), so
/// two independently constructed keys with the same name never alias or overwrite each other, even
/// across different Rust types. Clone a shared key handle (`key.clone()`) to read back the same
/// slot from your renderer or layer. Native-only (not exposed on wasm).
#[non_exhaustive]
pub struct RenderDataKey<T: Send + Sync + 'static> {
    token: Arc<Identifier>,
    marker: PhantomData<fn() -> T>,
}

impl<T: Send + Sync + 'static> RenderDataKey<T> {
    /// Create a fresh typed render-data key for `id` (`mymod:anim_state`).
    ///
    /// Each call produces a distinct key identity; share a single key (or clones of it) between
    /// your modifier and submit consumer.
    pub fn new(id: Identifier) -> Self {
        Self {
            token: Arc::new(id),
            marker: PhantomData,
        }
    }

    /// The namespaced identifier of this key.
    pub fn id(&self) -> &Identifier {
        &self.token
    }

    fn key_token(&self) -> KeyToken {
        KeyToken {
            token: Arc::clone(&self.token),
            type_id: TypeId::of::<T>(),
        }
    }
}

impl<T: Send + Sync + 'static> Clone for RenderDataKey<T> {
    fn clone(&self) -> Self {
        Self {
            token: Arc::clone(&self.token),
            marker: PhantomData,
        }
    }
}

impl<T: Send + Sync + 'static> fmt::Debug for RenderDataKey<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("RenderDataKey")
            .field(&*self.token)
            .field(&(Arc::as_ptr(&self.token) as usize))
            .finish()
    }
}

impl<T: Send + Sync + 'static> PartialEq for RenderDataKey<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.token, &other.token)
    }
}

impl<T: Send + Sync + 'static> Eq for RenderDataKey<T> {}

/// One stored value in [`RenderStateData`], carrying the mod id that inserted it so mod-owned
/// destructors always run inside a [`crate::callback_owner::CallbackOwner`] containment boundary.
#[derive(Clone)]
struct StoredRenderValue {
    value: Option<Arc<dyn Any + Send + Sync>>,
    mod_id: Option<&'static str>,
}

impl StoredRenderValue {
    fn new<T: Send + Sync + 'static>(value: T) -> Self {
        Self {
            value: Some(Arc::new(value)),
            mod_id: crate::content::crash::current_native_mod(),
        }
    }

    fn downcast_ref<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.value.as_ref()?.downcast_ref::<T>()
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.value, &other.value) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Drop for StoredRenderValue {
    fn drop(&mut self) {
        let Some(value) = self.value.take() else {
            return;
        };
        if let Some(mod_id) = self.mod_id {
            crate::callback_owner::CallbackOwner::for_mod(mod_id).dispose(
                "render-state data",
                "RenderStateData::drop",
                value,
            );
        } else if let Err(message) = crate::callback_owner::contain_unwind(move || drop(value)) {
            log::warn!(
                "Sunrise: unattributed render-state data destructor panicked ({message}); contained"
            );
        }
    }
}

// no wire: process-local per-frame typed data map attached to `EntityRenderState`.
/// Typed render data attached to a single [`EntityRenderState`] for the duration of one draw.
///
/// Allocates nothing when empty (when no modifier attaches data). Values are dropped as soon as
/// the draw's [`EntityRenderState`] is dropped at the end of the frame — never shared across
/// entities or carried across frames.
///
/// `PartialEq` compares stored entries by key identity and `Arc` pointer identity (`Arc::ptr_eq`),
/// so clones of the same extracted state compare equal while two independently inserted values
/// compare unequal. Native-only (not exposed on wasm).
#[non_exhaustive]
#[derive(Clone, Default)]
pub struct RenderStateData {
    entries: Option<BTreeMap<KeyToken, StoredRenderValue>>,
}

impl RenderStateData {
    /// Returns `true` when no render data has been attached to this state.
    pub fn is_empty(&self) -> bool {
        self.entries.as_ref().is_none_or(BTreeMap::is_empty)
    }

    /// Look up the typed value stored under `key`, if present and matching `T`.
    pub fn get<T: Send + Sync + 'static>(&self, key: &RenderDataKey<T>) -> Option<&T> {
        self.entries
            .as_ref()?
            .get(&key.key_token())?
            .downcast_ref::<T>()
    }

    /// Returns `true` if a value of type `T` is stored under `key`.
    pub fn contains<T: Send + Sync + 'static>(&self, key: &RenderDataKey<T>) -> bool {
        self.get(key).is_some()
    }

    /// Store `value` under `key`, replacing any earlier value for that key on this render state.
    pub fn insert<T: Send + Sync + 'static>(&mut self, key: &RenderDataKey<T>, value: T) {
        self.entries
            .get_or_insert_with(BTreeMap::new)
            .insert(key.key_token(), StoredRenderValue::new(value));
    }

    /// Remove any value stored under `key`, returning whether an entry was present.
    pub fn remove<T: Send + Sync + 'static>(&mut self, key: &RenderDataKey<T>) -> bool {
        self.entries
            .as_mut()
            .and_then(|map| map.remove(&key.key_token()))
            .is_some()
    }
}

impl fmt::Debug for RenderStateData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = f.debug_list();
        if let Some(entries) = &self.entries {
            for key in entries.keys() {
                list.entry(&*key.token);
            }
        }
        list.finish()
    }
}

impl PartialEq for RenderStateData {
    fn eq(&self, other: &Self) -> bool {
        match (&self.entries, &other.entries) {
            (None, None) => true,
            (None, Some(b)) => b.is_empty(),
            (Some(a), None) => a.is_empty(),
            (Some(a), Some(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((ka, va), (kb, vb))| ka == kb && va.ptr_eq(vb))
            }
        }
    }
}

/// A modifier that attaches typed data to an [`EntityRenderState`] right after vanilla extraction,
/// before host-less submission (`EntityRenderer::submit` or `EntityRenderLayer::submit`).
///
/// Mirrors NeoForge's `RegisterRenderStateModifiersEvent` callback. Never retain a live entity
/// reference across frames: copy or compute the frame's render inputs into `state` via
/// [`EntityRenderState::set_render_data`].
pub trait EntityRenderStateModifier: Send + Sync + 'static {
    /// Inspect the read-only `host` and optional live `entity` handle (`None` for synthetic
    /// previews without a world entity), and attach any frame data onto `state`.
    fn modify(
        &self,
        host: &dyn ClientHost,
        entity: Option<EntityRef>,
        state: &mut EntityRenderState,
    );
}

/// The modifier registry handed to `Hooks::register_render_state_modifiers`
/// (NeoForge's `RegisterRenderStateModifiersEvent`).
pub trait RenderStateModifiers {
    /// Register `modifier` to run after vanilla extraction for every entity matching `target`
    /// (reusing [`LayerTarget`]: `LayerTarget::Entity(id)` or `LayerTarget::Player(model)`).
    ///
    /// Asked once at client startup before the first resource load; each resource load resolves
    /// registered targets against the loaded entity types. Modifiers run once per entity draw in
    /// registration order, and both replacement renderers and entity layers read that same
    /// extracted state. Refuses `LayerTarget::Entity("minecraft:player")` (use
    /// `LayerTarget::Player(PlayerModel::Wide | Slim)` instead). Native-only (not on wasm).
    fn register(
        &mut self,
        target: LayerTarget,
        modifier: Arc<dyn EntityRenderStateModifier>,
    ) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_with_same_name_do_not_alias_and_clones_keep_identity() {
        let id = Identifier::parse("test:shared_name").unwrap();
        let key_u32: RenderDataKey<u32> = RenderDataKey::new(id.clone());
        let key_u32_other: RenderDataKey<u32> = RenderDataKey::new(id.clone());
        let key_str: RenderDataKey<String> = RenderDataKey::new(id);
        let key_u32_clone = key_u32.clone();

        assert_eq!(key_u32, key_u32_clone);
        assert_ne!(key_u32, key_u32_other);

        let mut data = RenderStateData::default();
        data.insert(&key_u32, 42u32);
        data.insert(&key_u32_other, 99u32);
        data.insert(&key_str, "hello".to_owned());

        assert_eq!(data.get(&key_u32), Some(&42));
        assert_eq!(data.get(&key_u32_clone), Some(&42));
        assert_eq!(data.get(&key_u32_other), Some(&99));
        assert_eq!(data.get(&key_str).map(String::as_str), Some("hello"));

        // Removing one same-name key leaves the others intact.
        assert!(data.remove(&key_u32_clone));
        assert_eq!(data.get(&key_u32), None);
        assert_eq!(data.get(&key_u32_other), Some(&99));
        assert_eq!(data.get(&key_str).map(String::as_str), Some("hello"));
    }

    #[test]
    fn unattributed_panicking_destructor_is_contained_on_drop_and_overwrite() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PanickingDrop(Arc<AtomicUsize>);
        impl Drop for PanickingDrop {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
                panic!("hostile destructor without mod attribution");
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let key: RenderDataKey<PanickingDrop> =
            RenderDataKey::new(Identifier::parse("test:hostile_drop").unwrap());

        let mut data = RenderStateData::default();
        // Outside any CallbackOwner::call, current_native_mod() is None.
        data.insert(&key, PanickingDrop(Arc::clone(&drops)));
        // Overwriting drops the previous last Arc inside the containment boundary.
        data.insert(&key, PanickingDrop(Arc::clone(&drops)));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        // Dropping RenderStateData drops the remaining Arc inside the containment boundary.
        drop(data);
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }
}
