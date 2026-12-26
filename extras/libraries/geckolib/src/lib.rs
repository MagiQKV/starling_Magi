//! Built-in GeckoLib 26.3 animation library mod for Sunrise.
//!
//! Ported from GeckoLib 26.3 (MIT License, Copyright (c) 2026 GeckoLib) onto Sunrise's typed mod
//! API, reusing Sunrise's rendering, texture, component, and `Wire` payload systems.
//!
//! ## Textures at nonstandard paths
//!
//! Sunrise resolves GeckoLib model textures from its sprite atlases rather than intercepting
//! standalone `SimpleTexture` loads. Textures stored under standard entity/item/block directories
//! are picked up automatically; textures at nonstandard paths (such as `textures/armor/` or
//! `textures/geo/`) must be declared in your mod's atlas definition (for example
//! `assets/minecraft/atlases/blocks.json`) with a `single` or `directory` source:
//!
//! ```json
//! {
//!   "sources": [
//!     { "type": "minecraft:directory", "source": "armor", "prefix": "armor/" },
//!     { "type": "minecraft:single", "resource": "mymod:geo/boss_skin" }
//!   ]
//! }
//! ```

pub mod animatable;
pub mod animation;
pub mod cache;
pub mod loading;
pub mod math;
pub mod model;
pub mod network;
pub mod renderer;

pub use animatable::{
    AnimatableInstanceCache, AnimatableManager, DataTicket, DataTickets, DefaultAnimations,
    GeoAnimatable, GeoRenderState, STACK_ANIMATABLE_ID, StackAnimatableIdComponent,
    next_stack_animatable_id,
};
pub use animation::{
    AnimationController, AnimationPoint, AnimationProcessor, AnimationTest, AnimationTimeline,
    BoneSnapshot, BoneSnapshots, ControllerState, EasingType, LoopType, PlayState, RawAnimation,
    Stage,
};
pub use cache::GeckoLibCache;
pub use cache::animation::{
    Animation, BakedAnimations, BoneAnimation, CustomInstructionKeyframeData, Keyframe,
    KeyframeMarkers, KeyframeStack, ParticleKeyframeData, SoundKeyframeData,
};
pub use cache::model::{
    BakedGeoModel, FaceDirection, GeoBone, GeoCube, GeoLocator, GeoQuad, GeoVertex, ModelProperties,
};
pub use loading::{
    AnimationLoadError, GeometryLoadError, parse_animations_json, parse_geometry_json,
};
pub use math::{MathParser, MathValue, MolangContext, MolangError};
pub use model::{DefaultedGeoModel, GeoModel};

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Embedded `sunrise-mod.toml` manifest, single source of truth for id, version, side, and flags.
pub const MANIFEST_TOML: &str = include_str!("../sunrise-mod.toml");
/// Mod ID matching `extras/libraries/geckolib/sunrise-mod.toml`.
pub const MOD_ID: &str = "geckolib";

/// Process-wide GeckoLib runtime shared by the built-in mod and any dependent native mod.
pub struct GeckoLibRuntime {
    cache: GeckoLibCache,
    triggers: network::TriggerQueue,
    instance_caches: std::sync::Mutex<Vec<std::sync::Weak<AnimatableInstanceCache>>>,
    armor_defaults: std::sync::Mutex<HashMap<mod_api::ItemKey, Option<renderer::EquippableData>>>,
}

impl GeckoLibRuntime {
    fn new() -> Self {
        Self {
            cache: GeckoLibCache::new(),
            triggers: network::TriggerQueue::new(),
            instance_caches: std::sync::Mutex::new(Vec::new()),
            armor_defaults: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// The shared baked model and animation cache.
    pub fn cache(&self) -> &GeckoLibCache {
        &self.cache
    }

    /// Queue of synced animation trigger/stop commands received from server payloads.
    pub fn triggers(&self) -> &network::TriggerQueue {
        &self.triggers
    }

    /// Track an entity or armour layer's [`AnimatableInstanceCache`] so `client_level_unload`
    /// clears it when the client drops the level (dimension change, disconnect, quit).
    pub fn register_instance_cache(&self, cache: &Arc<AnimatableInstanceCache>) {
        let mut caches = self
            .instance_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        caches.retain(|weak| weak.strong_count() > 0);
        caches.push(Arc::downgrade(cache));
    }

    /// Remove `entity_id` from every tracked [`AnimatableInstanceCache`] (called on client
    /// `entity_leave_level`).
    pub fn remove_entity_from_caches(&self, entity_id: i64) {
        let mut caches = self
            .instance_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        caches.retain(|weak| {
            if let Some(cache) = weak.upgrade() {
                cache.remove(entity_id);
                true
            } else {
                false
            }
        });
    }

    /// Clear every tracked [`AnimatableInstanceCache`] (called on `client_level_unload`).
    pub fn clear_instance_caches(&self) {
        let mut caches = self
            .instance_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        caches.retain(|weak| {
            if let Some(cache) = weak.upgrade() {
                cache.clear();
                true
            } else {
                false
            }
        });
    }

    /// Record an armour item key so [`Self::refresh_armor_defaults`] caches its default
    /// `minecraft:equippable` component whenever item defaults are bound.
    pub(crate) fn register_armor_item(&self, item: mod_api::ItemKey) {
        self.armor_defaults
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(item)
            .or_insert(None);
    }

    /// Refresh cached default `minecraft:equippable` components for every registered armour item
    /// through `ReloadContext::item_default_component` (called on `default_components_bound`).
    pub fn refresh_armor_defaults(&self, ctx: &dyn mod_api::ReloadContext) {
        use mod_api::Component;
        self.refresh_armor_defaults_with(|item| {
            ctx.item_default_component(item, renderer::EquippableComponent.id())
        });
    }

    pub(crate) fn refresh_armor_defaults_with(
        &self,
        mut lookup: impl FnMut(mod_api::ItemKey) -> Option<mod_api::Tag>,
    ) {
        use mod_api::Component;
        let keys: Vec<mod_api::ItemKey> = self
            .armor_defaults
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        let resolved: Vec<(mod_api::ItemKey, Option<renderer::EquippableData>)> = keys
            .into_iter()
            .map(|item| {
                let decoded =
                    lookup(item).and_then(|tag| renderer::EquippableComponent.decode(&tag));
                (item, decoded)
            })
            .collect();
        let mut map = self
            .armor_defaults
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (item, value) in resolved {
            map.insert(item, value);
        }
    }

    /// Look up the cached default `minecraft:equippable` component for `item`.
    pub(crate) fn default_equippable(
        &self,
        item: mod_api::ItemKey,
    ) -> Option<renderer::EquippableData> {
        self.armor_defaults
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&item)
            .and_then(Clone::clone)
    }
}

static RUNTIME: OnceLock<GeckoLibRuntime> = OnceLock::new();

/// Access the process-wide [`GeckoLibRuntime`] singleton.
pub fn runtime() -> &'static GeckoLibRuntime {
    RUNTIME.get_or_init(GeckoLibRuntime::new)
}

/// Prepare baked models from `(id, bytes)` pack entries, logging and skipping invalid files
/// (matching vanilla `SimpleJsonResourceReloadListener`).
pub(crate) fn prepare_models<'a>(
    entries: impl Iterator<Item = (&'a str, &'a [u8])>,
) -> HashMap<String, Arc<BakedGeoModel>> {
    let mut loaded = HashMap::new();
    for (id, bytes) in entries {
        let Ok(text) = std::str::from_utf8(bytes) else {
            log::warn!("geckolib: skipping non-UTF-8 geometry file '{id}'");
            continue;
        };
        match parse_geometry_json(text) {
            Ok(model) => {
                loaded.insert(id.to_owned(), Arc::new(model));
            }
            Err(err) => {
                log::warn!("geckolib: skipping invalid geometry '{id}': {err}");
            }
        }
    }
    loaded
}

/// Prepare baked animations from `(id, bytes)` pack entries, logging and skipping invalid files.
pub(crate) fn prepare_animations<'a>(
    entries: impl Iterator<Item = (&'a str, &'a [u8])>,
) -> HashMap<String, Arc<BakedAnimations>> {
    let mut loaded = HashMap::new();
    for (id, bytes) in entries {
        let Ok(text) = std::str::from_utf8(bytes) else {
            log::warn!("geckolib: skipping non-UTF-8 animation file '{id}'");
            continue;
        };
        match parse_animations_json(text) {
            Ok(anims) => {
                loaded.insert(id.to_owned(), Arc::new(anims));
            }
            Err(err) => {
                log::warn!("geckolib: skipping invalid animation '{id}': {err}");
            }
        }
    }
    loaded
}

#[derive(Default)]
struct ModelsReloadListener {
    /// The runtime a test applies into instead of the process-wide one.
    #[cfg(test)]
    target: Option<Arc<GeckoLibRuntime>>,
}

impl mod_api::ClientReloadListener for ModelsReloadListener {
    fn prepare(
        &self,
        context: &mod_api::ClientReloadContext,
    ) -> Result<Box<dyn FnOnce() + Send + 'static>, mod_api::ReloadResourceError> {
        let loaded = prepare_models(
            context
                .list()
                .filter_map(|id| context.read(id).map(|bytes| (id.as_str(), bytes))),
        );
        #[cfg(test)]
        let target = self.target.clone();
        Ok(Box::new(move || {
            #[cfg(test)]
            let rt: &GeckoLibRuntime = match &target {
                Some(t) => t,
                None => runtime(),
            };
            #[cfg(not(test))]
            let rt = runtime();
            rt.cache().replace_models(loaded);
            rt.triggers().clear();
        }))
    }
}

#[derive(Default)]
struct AnimationsReloadListener {
    /// The runtime a test applies into instead of the process-wide one.
    #[cfg(test)]
    target: Option<Arc<GeckoLibRuntime>>,
}

impl mod_api::ClientReloadListener for AnimationsReloadListener {
    fn prepare(
        &self,
        context: &mod_api::ClientReloadContext,
    ) -> Result<Box<dyn FnOnce() + Send + 'static>, mod_api::ReloadResourceError> {
        let loaded = prepare_animations(
            context
                .list()
                .filter_map(|id| context.read(id).map(|bytes| (id.as_str(), bytes))),
        );
        #[cfg(test)]
        let target = self.target.clone();
        Ok(Box::new(move || {
            #[cfg(test)]
            let rt: &GeckoLibRuntime = match &target {
                Some(t) => t,
                None => runtime(),
            };
            #[cfg(not(test))]
            let rt = runtime();
            rt.cache().replace_animations(loaded);
        }))
    }
}

/// Built-in GeckoLib mod entry point.
#[derive(Default)]
pub struct GeckoLibMod;

#[mod_api::sunrise_mod]
impl mod_api::Hooks for GeckoLibMod {
    fn register(
        &self,
        registrar: &mut dyn mod_api::Registrar,
        _ctx: &mod_api::RegistrationContext,
    ) {
        let _ = runtime();
        network::register_payloads(registrar);
    }

    fn component_types(
        &self,
        _ctx: &mod_api::RegistrationContext,
        event: &mut mod_api::ComponentTypesEvent<'_>,
    ) {
        event.register(
            mod_api::ComponentType::new(STACK_ANIMATABLE_ID).per_stack_instance_identity(),
        );
    }

    fn add_client_reload_listeners(
        &self,
        _ctx: &dyn mod_api::ClientReloadListenerContext,
        event: &mut mod_api::AddClientReloadListenersEvent<'_>,
    ) {
        let models_id =
            mod_api::Identifier::parse("geckolib:models").expect("valid geckolib listener id");
        if let Err(err) = event.listeners.add_listener(
            models_id,
            mod_api::FileToIdConverter::new("geckolib/models", ".geo.json")
                .expect("valid models converter"),
            Arc::new(ModelsReloadListener::default()),
        ) {
            log::warn!("geckolib: failed to register models reload listener: {err}");
        }
        let anims_id =
            mod_api::Identifier::parse("geckolib:animations").expect("valid geckolib listener id");
        if let Err(err) = event.listeners.add_listener(
            anims_id,
            mod_api::FileToIdConverter::new("geckolib/animations", ".animation.json")
                .expect("valid animations converter"),
            Arc::new(AnimationsReloadListener::default()),
        ) {
            log::warn!("geckolib: failed to register animations reload listener: {err}");
        }
    }

    fn default_components_bound(
        &self,
        ctx: &dyn mod_api::ReloadContext,
        _event: &mut mod_api::DefaultComponentsBoundEvent,
    ) {
        runtime().refresh_armor_defaults(ctx);
    }

    fn entity_leave_level(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityLeaveLevelEvent<'_>,
    ) {
        if matches!(host, mod_api::HostSide::Client(_)) {
            runtime().remove_entity_from_caches(i64::from(event.entity));
            runtime().triggers().remove_entity(event.entity);
        }
    }

    fn client_level_unload(
        &self,
        _host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientLevelUnloadEvent<'_>,
    ) {
        runtime().clear_instance_caches();
        runtime().triggers().clear();
    }
}

/// Hook entry point registered in `sunrise_official::BUILTINS`.
pub fn mod_hooks() -> Box<dyn mod_api::Hooks> {
    Box::new(GeckoLibMod)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::ClientReloadListener;
    use std::collections::BTreeMap;

    fn reload_context(entries: &[(&str, &[u8])]) -> mod_api::ClientReloadContext {
        use mod_api::__private::game::{ReloadContextNew, ReloadFilesNew};
        let files: BTreeMap<mod_api::Identifier, Vec<u8>> = entries
            .iter()
            .map(|(id, bytes)| (mod_api::Identifier::parse(id).unwrap(), bytes.to_vec()))
            .collect();
        mod_api::ClientReloadContext::new(ReloadFilesNew::new(files))
    }

    #[test]
    fn reload_listeners_prepare_and_apply_models_and_animations_into_cache() {
        let geo = br#"{
          "format_version": "1.12.0",
          "minecraft:geometry": [{
            "description": { "identifier": "geometry.drake" },
            "bones": [{ "name": "body", "pivot": [0, 0, 0], "cubes": [] }]
          }]
        }"#;
        let anim = br#"{
          "format_version": "1.8.0",
          "animations": {
            "idle": {
              "loop": true,
              "animation_length": 1.0,
              "bones": { "body": { "position": [4, 0, 0] } }
            }
          }
        }"#;

        let model_ctx = reload_context(&[
            ("mymod:entity/drake", geo.as_slice()),
            ("mymod:entity/broken", b"{not valid json"),
        ]);
        let anim_ctx = reload_context(&[
            ("mymod:entity/drake", anim.as_slice()),
            ("mymod:entity/broken", b"{not valid json"),
        ]);

        // Exercise the real `ClientReloadListener::prepare` -> apply path on a scoped runtime
        // so parallel unit tests are never affected by reload clears.
        let rt = Arc::new(GeckoLibRuntime::new());
        let models_listener = ModelsReloadListener {
            target: Some(Arc::clone(&rt)),
        };
        let anims_listener = AnimationsReloadListener {
            target: Some(Arc::clone(&rt)),
        };
        let apply_models = models_listener.prepare(&model_ctx).unwrap();
        let apply_anims = anims_listener.prepare(&anim_ctx).unwrap();
        apply_models();
        apply_anims();

        let model_id = DefaultedGeoModel::entity("mymod:drake").model_resource();
        let anim_id = DefaultedGeoModel::entity("mymod:drake").animation_resource();
        assert!(rt.cache().get_model(&model_id).is_some());
        assert!(rt.cache().get_animation(&anim_id, "idle").is_some());
        assert!(rt.cache().get_model("mymod:entity/broken").is_none());

        // Subsequent reload with an empty pack clears prior entries.
        let empty = reload_context(&[]);
        models_listener.prepare(&empty).unwrap()();
        anims_listener.prepare(&empty).unwrap()();
        assert!(rt.cache().get_model(&model_id).is_none());
        assert!(rt.cache().get_animation(&anim_id, "idle").is_none());
    }

    #[test]
    fn client_entity_leave_evicts_only_the_leaving_entity_from_caches_and_triggers() {
        let rt = GeckoLibRuntime::new();
        let cache = Arc::new(AnimatableInstanceCache::new());
        rt.register_instance_cache(&cache);
        cache.manager_for(41, |_| {});
        cache.manager_for(42, |_| {});
        rt.triggers().push_entity(
            41,
            network::PendingAnimCommand::Trigger {
                controller_name: Some("main".into()),
                anim_name: "idle".into(),
            },
        );
        rt.triggers().push_entity(
            42,
            network::PendingAnimCommand::Trigger {
                controller_name: Some("main".into()),
                anim_name: "idle".into(),
            },
        );

        rt.remove_entity_from_caches(41);
        rt.triggers().remove_entity(41);

        assert_eq!(cache.len(), 1);
        assert_eq!(rt.triggers().pending_entity_count(41), 0);
        assert_eq!(rt.triggers().pending_entity_count(42), 1);
    }
}
