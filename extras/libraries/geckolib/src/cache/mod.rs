//! Baked model and animation caches for GeckoLib.

pub mod animation;
pub mod model;

use crate::loading::{parse_animations_json, parse_geometry_json};
use animation::{Animation, BakedAnimations};
use model::BakedGeoModel;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// Thread-safe cache of baked Bedrock geometry models and animations, keyed by GeckoLib 26.3
/// resource ID (e.g. `"mymod:entity/example"` under `assets/<ns>/geckolib/models/*.geo.json` and
/// `assets/<ns>/geckolib/animations/*.animation.json`).
#[derive(Default)]
pub struct GeckoLibCache {
    models: RwLock<HashMap<String, Arc<BakedGeoModel>>>,
    animations: RwLock<HashMap<String, Arc<BakedAnimations>>>,
}

impl GeckoLibCache {
    /// Create an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all cached models and animations (called on client resource reload).
    pub fn clear(&self) {
        if let Ok(mut m) = self.models.write() {
            m.clear();
        }
        if let Ok(mut a) = self.animations.write() {
            a.clear();
        }
    }

    /// Atomically replace all cached models (used by the client reload listener apply phase).
    pub fn replace_models(&self, next: HashMap<String, Arc<BakedGeoModel>>) {
        if let Ok(mut m) = self.models.write() {
            *m = next;
        }
    }

    /// Atomically replace all cached animations (used by the client reload listener apply phase).
    pub fn replace_animations(&self, next: HashMap<String, Arc<BakedAnimations>>) {
        if let Ok(mut a) = self.animations.write() {
            *a = next;
        }
    }

    /// Insert a baked geometry model directly.
    pub fn insert_model(&self, id: impl Into<String>, model: Arc<BakedGeoModel>) {
        if let Ok(mut m) = self.models.write() {
            m.insert(id.into(), model);
        }
    }

    /// Parse and cache a `.geo.json` string under `id`.
    pub fn load_model_json(
        &self,
        id: impl Into<String>,
        json: &str,
    ) -> Result<Arc<BakedGeoModel>, crate::loading::GeometryLoadError> {
        let model = Arc::new(parse_geometry_json(json)?);
        self.insert_model(id, Arc::clone(&model));
        Ok(model)
    }

    /// Look up a cached baked geometry model.
    pub fn get_model(&self, id: &str) -> Option<Arc<BakedGeoModel>> {
        self.models.read().ok()?.get(id).cloned()
    }

    /// Insert baked animations directly.
    pub fn insert_animations(&self, id: impl Into<String>, anims: Arc<BakedAnimations>) {
        if let Ok(mut a) = self.animations.write() {
            a.insert(id.into(), anims);
        }
    }

    /// Parse and cache an `.animation.json` string under `id`.
    pub fn load_animations_json(
        &self,
        id: impl Into<String>,
        json: &str,
    ) -> Result<Arc<BakedAnimations>, crate::loading::AnimationLoadError> {
        let anims = Arc::new(parse_animations_json(json)?);
        self.insert_animations(id, Arc::clone(&anims));
        Ok(anims)
    }

    /// Look up a cached animation file.
    pub fn get_animations(&self, id: &str) -> Option<Arc<BakedAnimations>> {
        self.animations.read().ok()?.get(id).cloned()
    }

    /// Look up a single named [`Animation`] inside a cached animation file.
    pub fn get_animation(&self, file_id: &str, anim_name: &str) -> Option<Arc<Animation>> {
        let file = self.get_animations(file_id)?;
        file.get(anim_name).cloned()
    }
}
