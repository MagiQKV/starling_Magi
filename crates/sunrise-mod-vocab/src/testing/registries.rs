//! The registries fake: item reports, item slots, content menu types, and loaded mods.
use crate::{ItemStack, MenuKey, Tag};
use std::collections::{BTreeMap, HashMap, HashSet};

// no wire: in-process testing harness state, not a mod boundary payload.
/// Fake registries: item components, item slots, content menu types, and loaded mods.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FakeRegistries {
    components: HashMap<(String, String), Tag>,
    containers: HashMap<String, usize>,
    menus: BTreeMap<String, usize>,
    menu_keys: Vec<MenuKey>,
    loaded: HashSet<String>,
    fluid_sounds: HashMap<String, (&'static str, &'static str)>,
    fluid_buckets: HashMap<String, String>,
}

impl FakeRegistries {
    /// Complete the current load's item table before creating stacks. Call once after part
    /// registration, with every fake item id. Without registered parts, starts an empty load.
    pub fn resolve_items(
        &mut self,
        ids: impl IntoIterator<Item = crate::Identifier>,
    ) -> Result<(), Vec<super::ItemKeyError>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let ids: Vec<_> = ids.into_iter().map(|id| id.to_string()).collect();
        crate::content::registry_keys::resolve_items(ids.iter().map(String::as_str))
    }
    /// Complete the current load's fluid table with `ids`, as the game does once the fluid
    /// registry loads, so `host.fluid_key` and stacks of them work.
    pub fn resolve_fluids<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), Vec<crate::UnknownFluid>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let ids: Vec<_> = ids.into_iter().collect();
        crate::content::registry_keys::resolve_fluids(&ids, &[])
    }
    pub(super) fn resolved_item_id(key: crate::ItemKey) -> Option<&'static str> {
        crate::parts::installed()?.resolved_items.get()?.id(key.0)
    }

    /// Gives item `item` the default `component` `value`, as its item report would.
    pub fn item_component(&mut self, item: &str, component: &str, value: Tag) -> &mut Self {
        self.components
            .insert((item.to_owned(), component.to_owned()), value);
        self
    }
    /// Gives item `item` `slots` slots of the game's own, as `item_container` answers for a
    /// mod's backpack; they read empty.
    pub fn item_slots(&mut self, item: &str, slots: usize) -> &mut Self {
        self.containers.insert(item.to_owned(), slots);
        self
    }
    /// Declares content menu type `id` with `data_slots` on this fake and returns its `MenuKey`.
    pub fn menu_type(&mut self, id: &str, data_slots: usize) -> Result<MenuKey, Vec<String>> {
        if crate::parts::installed().is_none() {
            crate::parts::install_input(
                crate::__private::parts_installation::InstalledInput::default(),
            );
        }
        let (key, canonical) = crate::content::registry_keys::intern_menu(id)?;
        if !self.menus.contains_key(&canonical) {
            self.menu_keys.push(key);
        }
        self.menus.insert(canonical, data_slots);
        Ok(key)
    }
    /// The menu keys this fake declared, in declaration order.
    pub(super) fn menu_keys(&self) -> Vec<MenuKey> {
        self.menu_keys.clone()
    }
    /// The data slots the fake's menu type `id` declares, if a test declared it.
    pub(super) fn menu_data_slots(&self, id: &str) -> Option<usize> {
        self.menus.get(id).copied()
    }
    /// Gives fluid `fluid` the sounds a bucket plays as it fills with it (`pickup`) and empties
    /// it (`empty`), as [`FluidKey::pickup_sound`](crate::FluidKey::pickup_sound) and
    /// [`FluidKey::empty_sound`](crate::FluidKey::empty_sound) answer; a fluid not given any has
    /// none, as a tank-only fluid has none in the game.
    pub fn fluid_sounds(
        &mut self,
        fluid: &str,
        pickup: &'static str,
        empty: &'static str,
    ) -> &mut Self {
        self.fluid_sounds.insert(fluid.to_owned(), (pickup, empty));
        self
    }
    /// Gives fluid `fluid` the bucket `item` the game registers for it, as `fluid_bucket`
    /// answers and `bucket_fluid` answers back; a fluid not given one has none.
    pub fn fluid_bucket(&mut self, fluid: &str, item: &str) -> &mut Self {
        self.fluid_buckets.insert(fluid.to_owned(), item.to_owned());
        self
    }
    /// Marks mod `id` as loaded.
    pub fn loaded(&mut self, id: &str) -> &mut Self {
        self.loaded.insert(id.to_owned());
        self
    }

    /// Item `item`'s default `component`. Every item's report has `minecraft:max_stack_size`,
    /// 64 unless given.
    pub(super) fn default_component(&self, item: &str, component: &str) -> Option<Tag> {
        let given = self
            .components
            .get(&(item.to_owned(), component.to_owned()))
            .cloned();
        given.or_else(|| (component == "minecraft:max_stack_size").then_some(Tag::Int(64)))
    }
    /// How many of item `item` one stack holds.
    pub(super) fn max_stack_size(&self, item: &str) -> u32 {
        match self.default_component(item, "minecraft:max_stack_size") {
            Some(Tag::Int(size)) => u32::try_from(size).unwrap_or(0),
            _ => 64,
        }
    }
    /// The slots `stack` holds, when its item has any.
    pub(super) fn container_slots(&self, stack: &ItemStack) -> Option<Vec<Option<ItemStack>>> {
        self.containers
            .get(Self::resolved_item_id(stack.item())?)
            .map(|&slots| vec![None; slots])
    }
    /// The sound a bucket plays filling with `fluid` (`pickup`) or emptying it, if given.
    pub(super) fn fluid_sound(&self, fluid: crate::FluidKey, pickup: bool) -> Option<&'static str> {
        self.fluid_sound_named(crate::content::registry_keys::fluid_id(fluid)?, pickup)
    }
    /// [`Self::fluid_sound`] for the fluid's registered name, as a queued effect keeps it.
    pub(super) fn fluid_sound_named(&self, fluid: &str, pickup: bool) -> Option<&'static str> {
        let (fill, empty) = self.fluid_sounds.get(fluid)?;
        Some(if pickup { fill } else { empty })
    }
    /// The bucket `fluid` was given, resolved.
    pub(super) fn bucket_of(&self, fluid: crate::FluidKey) -> Option<crate::ItemKey> {
        let id = crate::content::registry_keys::fluid_id(fluid)?;
        crate::content::registry_keys::item_key(self.fluid_buckets.get(id)?)
    }
    /// The fluid whose bucket `bucket` was given as, resolved.
    pub(super) fn fluid_of(&self, bucket: crate::ItemKey) -> Option<crate::FluidKey> {
        let item = crate::content::registry_keys::item_id(bucket)?;
        let (fluid, _) = self
            .fluid_buckets
            .iter()
            .find(|(_, known)| *known == item)?;
        crate::content::registry_keys::fluid_key(fluid)
    }
    pub(super) fn is_loaded(&self, id: &str) -> bool {
        self.loaded.contains(id)
    }
}

// A fake has an authoritative empty tag registry; it never invents members.
impl crate::Tags for FakeRegistries {
    fn key(&self, id: &crate::Identifier) -> Option<crate::TagKey> {
        crate::world::tags::tag_key(id)
    }
    fn is_in_tag(&self, item: crate::ItemKey, _: crate::TagKey<crate::ItemKey>) -> Option<bool> {
        Self::resolved_item_id(item)?;
        Some(false)
    }
    fn item_tags(&self, item: crate::ItemKey) -> Option<Vec<crate::Identifier>> {
        Self::resolved_item_id(item)?;
        Some(Vec::new())
    }
    fn item_tag_names(&self) -> Option<Vec<crate::Identifier>> {
        crate::parts::installed()?.resolved_items.get()?;
        Some(Vec::new())
    }
    fn block_in_tag(
        &self,
        block: crate::BlockKey,
        _: crate::TagKey<crate::BlockKey>,
    ) -> Option<bool> {
        crate::parts::installed()?
            .resolved_blocks
            .get()?
            .names
            .id(block.0)?;
        Some(false)
    }
    fn block_tags(&self, block: crate::BlockKey) -> Option<Vec<crate::Identifier>> {
        crate::parts::installed()?
            .resolved_blocks
            .get()?
            .names
            .id(block.0)?;
        Some(Vec::new())
    }
    fn fluid_in_tag(
        &self,
        fluid: crate::FluidKey,
        _: crate::TagKey<crate::FluidKey>,
    ) -> Option<bool> {
        crate::parts::resolved_fluids().get()?.id(fluid.0)?;
        Some(false)
    }
    fn fluid_tags(&self, fluid: crate::FluidKey) -> Option<Vec<crate::Identifier>> {
        crate::parts::resolved_fluids().get()?.id(fluid.0)?;
        Some(Vec::new())
    }
    fn items(&self, _: crate::TagKey<crate::ItemKey>) -> crate::TagMembers<crate::ItemKey> {
        if crate::parts::installed()
            .and_then(|parts| parts.resolved_items.get())
            .is_some()
        {
            crate::TagMembers::Missing
        } else {
            crate::TagMembers::Unavailable
        }
    }
    fn fluids(&self, _: crate::TagKey<crate::FluidKey>) -> crate::TagMembers<crate::FluidKey> {
        if crate::parts::resolved_fluids().get().is_some() {
            crate::TagMembers::Missing
        } else {
            crate::TagMembers::Unavailable
        }
    }
    fn blocks(&self, _: crate::TagKey<crate::BlockKey>) -> crate::TagMembers<crate::BlockKey> {
        if crate::parts::installed()
            .and_then(|parts| parts.resolved_blocks.get())
            .is_some()
        {
            crate::TagMembers::Missing
        } else {
            crate::TagMembers::Unavailable
        }
    }
}
