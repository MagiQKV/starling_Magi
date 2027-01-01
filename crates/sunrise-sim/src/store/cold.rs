use std::{fmt, sync::Arc};

use mod_api::EntityId;
use sunrise_core::{
    java_hash_set::JavaHashSet,
    nbt::{JavaString, Tag},
    random::EntityRandom,
};
use sunrise_level::random_source::fresh_entity_random;

use super::codec::RetainedBranch;

pub type CustomName = Tag;

pub struct ColdBase {
    tags: JavaHashSet<JavaString>, // ORDER: Entity.tags
    pub custom_name: Option<Arc<CustomName>>,
    pub unknown_nbt: Vec<(String, Tag)>,
    pub retained: Vec<RetainedBranch<EntityId>>,
    /// None where the body owns the one random: a player (`PlayerMotion.random`) or a server mob, mannequin or dragon.
    pub random: Option<EntityRandom>,
}

impl Default for ColdBase {
    fn default() -> Self {
        Self::new()
    }
}

impl ColdBase {
    pub fn new() -> Self {
        Self::with_random(fresh_entity_random())
    }

    pub fn with_random(random: EntityRandom) -> Self {
        Self::with_random_and_tags(random, JavaHashSet::default())
    }

    /// A player body's cold state: its one random is `PlayerMotion.random`, so it holds none and takes no seed.
    pub fn for_player() -> Self {
        Self::build(None, JavaHashSet::default())
    }

    pub fn with_tags(tags: JavaHashSet<JavaString>) -> Self {
        Self::with_random_and_tags(fresh_entity_random(), tags)
    }

    pub fn with_random_and_tags(random: EntityRandom, tags: JavaHashSet<JavaString>) -> Self {
        Self::build(Some(random), tags)
    }

    pub fn with_optional_random_and_tags(
        random: Option<EntityRandom>,
        tags: JavaHashSet<JavaString>, // ORDER: Entity.tags
    ) -> Self {
        Self::build(random, tags)
    }

    fn build(random: Option<EntityRandom>, tags: JavaHashSet<JavaString>) -> Self {
        Self {
            tags,
            custom_name: None,
            unknown_nbt: Vec::new(),
            retained: Vec::new(),
            random,
        }
    }

    /// Builds an unpublished cold body loading tags into a fresh 16-bucket set in NBT order.
    pub fn load_fresh(nbt_order: impl IntoIterator<Item = JavaString>) -> Self {
        let mut tags = JavaHashSet::default(); // ORDER: Entity.tags
        tags.extend(nbt_order);
        Self::with_tags(tags)
    }

    pub fn tags(&self) -> &JavaHashSet<JavaString> {
        &self.tags
    }

    /// Initializes tags on an unpublished body; a published body's tags change through `TagAuthority` only.
    pub(crate) fn set_initial_tags(&mut self, tags: JavaHashSet<JavaString>) {
        self.tags = tags;
    }

    /// Loads tags in NBT order into an unpublished body's tag set.
    pub fn load_initial_tags(&mut self, nbt_order: impl IntoIterator<Item = JavaString>) {
        self.tags.clear();
        self.tags.extend(nbt_order);
    }

    pub(super) fn tags_mut_raw(&mut self) -> &mut JavaHashSet<JavaString> {
        &mut self.tags
    }

    pub(super) fn restore_tags_raw(&mut self, tags: JavaHashSet<JavaString>) {
        self.tags = tags;
    }

    pub fn custom_name(&self) -> Option<&CustomName> {
        self.custom_name.as_deref()
    }

    pub fn custom_name_arc(&self) -> Option<&Arc<CustomName>> {
        self.custom_name.as_ref()
    }

    pub fn set_custom_name_arc(&mut self, name: Option<Arc<CustomName>>) {
        self.custom_name = name;
    }

    pub fn set_custom_name_raw(
        &mut self,
        name: Option<Arc<CustomName>>,
    ) -> Option<Arc<CustomName>> {
        std::mem::replace(&mut self.custom_name, name)
    }

    pub fn clear_unknown_nbt(&mut self) {
        self.unknown_nbt.clear();
    }
}

impl fmt::Debug for ColdBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ColdBase")
            .field("tags", &self.tags)
            .field("custom_name", &self.custom_name)
            .field("unknown_nbt_len", &self.unknown_nbt.len())
            .field("retained_len", &self.retained.len())
            .field("random", &self.random)
            .finish()
    }
}
