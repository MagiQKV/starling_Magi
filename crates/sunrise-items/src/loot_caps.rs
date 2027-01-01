//! Items-owned K-P1 capabilities: the item side of a loot roll, its registry rows and the sequence pool.
use crate::equipment::SLOT_NAMES;
use crate::item_data::raw_template_tag;
use crate::items::{ItemStack, Items, TagRegistry};
use crate::loot_candidate::LootCandidate;
use crate::random_sequences::RandomSequences;
use std::borrow::Cow;
use std::sync::Arc;
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_game_data::tags::TagGeneration;
use sunrise_world::loot::access::{
    LootEntityFacts, LootError, LootItems, LootRegistries, LootRootModifier, LootSequences,
};
use sunrise_world::loot::kinds::{ContainerComponent, RegistryKind};
use sunrise_world::loot::roll_random::RollRandom;
use sunrise_world::loot::tree::HolderSetNode;
use sunrise_world::loot::{
    ApiExplorationMap, LootAbilityTool, LootListAccess, LootStackAccess, LootStackEditAccess,
    LootTags, LootToolAccess,
};
use sunrise_world::rows::{ItemRow, RegistryRows, RowRegistry};

const AIR: &str = "minecraft:air";
const BOOK: &str = "minecraft:book";
const ENCHANTED_BOOK: &str = "minecraft:enchanted_book";
const ENCHANTMENTS: &str = "minecraft:enchantments";
/// `ItemContainerContents.MAX_SIZE`.
const CONTAINER_SLOTS: i32 = 256;

/// The candidate for a resident stack, for callers outside this crate that hold an `ItemStack`.
pub fn stack_candidate(stack: ItemStack) -> LootCandidate {
    LootCandidate::from_stack(stack)
}

/// A root modifier's live output list, owned so a `&mut dyn LootListAccess` can downcast to it.
pub struct LootCandidateList(pub Vec<LootCandidate>);

impl LootListAccess for LootCandidateList {
    fn accepts_component(&self, id: &str, value: &Tag) -> bool {
        id != "minecraft:trim" || crate::item_data::trim::payload_ok(value)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn get(&self, index: usize) -> Option<&dyn LootStackAccess> {
        self.0.get(index).map(|stack| stack as &dyn LootStackAccess)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut dyn LootStackEditAccess> {
        self.0
            .get_mut(index)
            .map(|stack| stack as &mut dyn LootStackEditAccess)
    }

    fn push_empty(&mut self, item_id: &str) -> &mut dyn LootStackEditAccess {
        self.0.push(LootCandidate::from_item(item_id, 1));
        self.0.last_mut().expect("just pushed")
    }

    fn insert_empty(
        &mut self,
        index: usize,
        item_id: &str,
    ) -> Option<&mut dyn LootStackEditAccess> {
        if index > self.0.len() {
            return None;
        }
        self.0.insert(index, LootCandidate::from_item(item_id, 1));
        Some(&mut self.0[index])
    }

    fn remove(&mut self, index: usize) -> bool {
        if index >= self.0.len() {
            return false;
        }
        self.0.remove(index);
        true
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }

    fn swap(&mut self, a: usize, b: usize) -> bool {
        if a >= self.0.len() || b >= self.0.len() {
            return false;
        }
        self.0.swap(a, b);
        true
    }

    fn reverse(&mut self) {
        self.0.reverse();
    }

    fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.0.len() || to >= self.0.len() {
            return false;
        }
        match from.cmp(&to) {
            std::cmp::Ordering::Less => self.0[from..=to].rotate_left(1),
            std::cmp::Ordering::Greater => self.0[to..=from].rotate_right(1),
            std::cmp::Ordering::Equal => {}
        }
        true
    }
}

/// A registry name without the `minecraft:` namespace, as the items tag tables key them.
fn bare_registry(registry: &str) -> &str {
    registry.strip_prefix("minecraft:").unwrap_or(registry)
}

/// A tag or entry id without `#`, in the `minecraft` namespace when it names none.
fn namespaced(id: &str) -> Cow<'_, str> {
    let id = id.strip_prefix('#').unwrap_or(id);
    if id.contains(':') {
        Cow::Borrowed(id)
    } else {
        Cow::Owned(format!("minecraft:{id}"))
    }
}

/// Each stack of a list component with its position.
fn positions(list: &[ItemStack]) -> Vec<(i32, ItemStack)> {
    list.iter().cloned().zip(0..).map(|(s, i)| (i, s)).collect()
}

/// `Identifier.compareTo`'s key: path, then namespace.
fn identifier_order(id: &str) -> (&str, &str) {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    (path, namespace)
}

/// The items tag table for a row registry; rows exist only for these.
fn row_tag_registry(registry: RowRegistry) -> Option<TagRegistry> {
    match registry {
        RowRegistry::ITEM => Some(TagRegistry::Item),
        RowRegistry::BLOCK => Some(TagRegistry::Block),
        RowRegistry::ENTITY_TYPE => Some(TagRegistry::EntityType),
        RowRegistry::DAMAGE_TYPE => Some(TagRegistry::DamageType),
        _ => None,
    }
}

/// Rows, tags and ids of one registry generation, all answered by its `TagGeneration`.
pub struct ItemRegistries<'g> {
    generation: &'g TagGeneration,
}

impl<'g> ItemRegistries<'g> {
    pub fn bind(generation: &'g TagGeneration) -> Self {
        Self { generation }
    }
}

impl RegistryRows for ItemRegistries<'_> {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        RegistryRows::row(self.generation, registry, id)
    }

    fn has_tag(&self, registry: RowRegistry, tag: &Identifier, row: u32) -> bool {
        RegistryRows::has_tag(self.generation, registry, tag, row)
    }

    fn tag_members(
        &self,
        registry: RowRegistry,
        tag: &Identifier,
    ) -> sunrise_world::rows::TagMembership<'_> {
        RegistryRows::tag_members(self.generation, registry, tag)
    }
}

impl LootRegistries for ItemRegistries<'_> {
    fn item_id(&self, row: ItemRow) -> Option<&Identifier> {
        self.id_of(RowRegistry::ITEM, row.0)
    }

    fn id_of(&self, registry: RowRegistry, row: u32) -> Option<&Identifier> {
        self.generation.rows().id_of(registry, row)
    }
}

/// `LootItems` over live item stacks: candidates keep their resident `ItemStack` and pending edits.
pub struct ItemCaps<'a> {
    items: &'a Items,
    registries: &'a dyn LootRegistries,
    root_modifiers: Vec<Arc<dyn LootRootModifier<ItemCaps<'a>>>>,
}

impl<'a> ItemCaps<'a> {
    pub fn new(items: &'a Items, registries: &'a dyn LootRegistries) -> Self {
        Self {
            items,
            registries,
            root_modifiers: Vec::new(),
        }
    }

    /// The registry rows these caps read, for the caps' own lifetime.
    pub fn registries(&self) -> &'a dyn LootRegistries {
        self.registries
    }

    /// The installed root modifiers in application order.
    #[must_use]
    pub fn with_root_modifiers(
        mut self,
        root_modifiers: Vec<Arc<dyn LootRootModifier<ItemCaps<'a>>>>,
    ) -> Self {
        self.root_modifiers = root_modifiers;
        self
    }

    /// The candidate's stack with its pending removal markers resolved against the prototype.
    fn resolved(&self, c: &LootCandidate) -> ItemStack {
        c.clone().into_item_stack(self.items)
    }

    /// The enchantments a holder set names, or `default` when the function leaves it out.
    fn enchantment_pool(
        &self,
        options: Option<&HolderSetNode>,
        default: impl FnOnce(&crate::enchant::Enchantments) -> Vec<Arc<str>>,
    ) -> Result<Vec<Arc<str>>, LootError> {
        let enchantments = &self.items.enchantments;
        let Some(node) = options else {
            return Ok(default(enchantments));
        };
        if node.registry != RegistryKind::Enchantment {
            return Err(LootError::Effect(format!(
                "enchantment options name the {:?} registry",
                node.registry
            )));
        }
        Ok(match &node.tag {
            Some(tag) => enchantments.tag(tag.as_str()).to_vec(),
            None => node.ids.iter().map(|id| Arc::from(id.as_str())).collect(),
        })
    }

    /// `ItemStack.get(component)` for a contents component: each stored stack with its slot (its position for a list), `None` when absent.
    fn contents_of(
        &self,
        stack: &ItemStack,
        component: ContainerComponent,
    ) -> Option<Vec<(i32, ItemStack)>> {
        let data = stack.component_data(self.items.get(&stack.item), component.id())?;
        Some(match component {
            ContainerComponent::Container => data
                .container
                .iter()
                .map(|(slot, s)| (i32::from(*slot), s.clone()))
                .collect(),
            ContainerComponent::BundleContents => positions(&data.bundle_contents),
            ContainerComponent::ChargedProjectiles => positions(&data.charged),
        })
    }

    /// `ContainerComponentManipulator.setContents`: empty stacks leave no entry, a container keeps each stack's slot.
    fn write_contents(
        &self,
        c: &mut LootCandidate,
        component: ContainerComponent,
        contents: Vec<(i32, ItemStack)>,
    ) -> Result<(), LootError> {
        let filled = contents.into_iter().filter(|(_, stack)| !stack.is_empty());
        let value = match component {
            ContainerComponent::Container => Tag::List(
                filled
                    .map(|(slot, stack)| {
                        if !(0..CONTAINER_SLOTS).contains(&slot) {
                            return Err(LootError::Effect(format!(
                                "container slot {slot} is outside 0..{CONTAINER_SLOTS}"
                            )));
                        }
                        Ok(Tag::compound([
                            ("slot", Tag::Int(slot)),
                            ("item", raw_template_tag(&stack)),
                        ]))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            ContainerComponent::BundleContents | ContainerComponent::ChargedProjectiles => {
                Tag::List(filled.map(|(_, stack)| raw_template_tag(&stack)).collect())
            }
        };
        let id = component.id();
        let mut components: Vec<_> = c
            .components()
            .iter()
            .filter(|(key, _)| key.strip_prefix('!').unwrap_or(key.as_str()) != id)
            .cloned()
            .collect();
        components.push((id.to_owned(), Some(value)));
        c.set_components(components);
        Ok(())
    }
}

impl<'a> LootItems for ItemCaps<'a> {
    type Stack = ItemStack;
    type Candidate = LootCandidate;

    fn registries(&self) -> &dyn LootRegistries {
        self.registries
    }

    fn candidate(&self, item: ItemRow, count: i32) -> LootCandidate {
        let id = self
            .registries
            .item_id(item)
            .expect("a loot item row comes from the bound registry generation");
        LootCandidate::from_item(id.as_str(), count)
    }

    fn from_stack(&self, stack: ItemStack) -> LootCandidate {
        LootCandidate::from_stack(stack)
    }

    fn edit<'c>(&self, c: &'c mut LootCandidate) -> &'c mut dyn LootStackEditAccess {
        c
    }

    fn max_stack(&self, c: &LootCandidate) -> i32 {
        c.max_stack_view(self.items)
    }

    fn split(&self, c: LootCandidate, at: i32) -> (LootCandidate, LootCandidate) {
        c.split_at(at)
    }

    fn into_stack(&self, c: LootCandidate) -> ItemStack {
        c.into_item_stack(self.items)
    }

    fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<ItemCaps<'a>>>] {
        &self.root_modifiers
    }

    /// `ItemStack.getMaxDamage` when `ItemStack.isDamageableItem`, else `None`.
    fn max_damage(&self, c: &LootCandidate) -> Option<i32> {
        let stack = self.resolved(c);
        let unbreakable_default = self
            .items
            .component_defaults
            .get(stack.item.as_ref())
            .is_some_and(|defaults| defaults.get_str("minecraft:unbreakable").is_some())
            && !stack
                .data()
                .is_some_and(|data| data.removes_component("minecraft:unbreakable"));
        if unbreakable_default {
            return None;
        }
        let max = crate::durability::stack_max_damage(self.items, &stack);
        (max > 0).then(|| i32::try_from(max).unwrap_or(i32::MAX))
    }

    /// `EnchantmentHelper.getEnchantmentLevel`: the best level over the slots the enchantment acts in.
    fn enchantment_level(&self, enchantment: &Identifier, holder: LootEntityFacts<'_>) -> i32 {
        let Some(definition) = self.items.enchantments.get(enchantment.as_str()) else {
            return 0;
        };
        EquipmentSlot::ALL
            .into_iter()
            .filter(|slot| definition.matches_slot(SLOT_NAMES[*slot as usize]))
            .filter_map(|slot| holder.lazy.equipment(slot))
            // A book's view lists its stored enchantments, which the equipment level never reads.
            .filter(|stack| stack.count() > 0 && !matches!(stack.item_id(), AIR | ENCHANTED_BOOK))
            .filter_map(|stack| {
                stack
                    .enchantments()
                    .iter()
                    .find(|(id, _)| id == enchantment.as_str())
                    .map(|(_, level)| *level)
            })
            .max()
            .unwrap_or(0)
    }

    fn tag_rows(&self, registry: RowRegistry, tag: &Identifier) -> Option<Vec<u32>> {
        let members = self
            .items
            .tag_members(row_tag_registry(registry)?, tag.as_str())?;
        members
            .iter()
            .map(|id| {
                let id = Identifier::parse(id).ok()?;
                self.registries.row(registry, &id)
            })
            .collect()
    }

    fn tag_members(&self, registry: &str, tag: &Identifier) -> Option<Vec<String>> {
        match bare_registry(registry) {
            "enchantment" => {
                let enchantments = &self.items.enchantments;
                enchantments
                    .tags
                    .get(tag.as_str())
                    .map(|members| members.iter().map(|id| id.to_string()).collect())
            }
            bare => LootTags::members(self.items, bare, tag.as_str()),
        }
    }

    fn registry_ids(&self, registry: &str) -> Option<Vec<String>> {
        match bare_registry(registry) {
            "item" => Some(
                self.items
                    .registry_order
                    .iter()
                    .map(|id| id.to_string())
                    .collect(),
            ),
            "enchantment" => Some(
                self.items
                    .enchantments
                    .list
                    .iter()
                    .map(|e| e.id.to_string())
                    .collect(),
            ),
            "potion" => Some(
                sunrise_game_data::potions::POTIONS
                    .iter()
                    .map(|potion| format!("minecraft:{}", potion.id))
                    .collect(),
            ),
            "mob_effect" => Some(
                sunrise_game_data::potions::all_effects()
                    .map(|effect| namespaced(effect.id).into_owned())
                    .collect(),
            ),
            "instrument" => {
                let mut ids: Vec<String> = self.items.instruments.keys().cloned().collect();
                // `RegistryDataLoader` registers a data-driven registry in `Identifier` order.
                ids.sort_by(|a, b| identifier_order(a).cmp(&identifier_order(b)));
                Some(ids)
            }
            _ => None,
        }
    }

    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> Option<bool> {
        let (tag, id) = (namespaced(tag), namespaced(id));
        match bare_registry(registry) {
            "item" => Some(self.items.item_in_tag(&tag, &id)),
            "enchantment" => Some(self.items.enchantments.in_tag(&tag, &id)),
            bare @ ("block" | "fluid" | "entity_type" | "worldgen/biome" | "worldgen/structure"
            | "potion" | "damage_type" | "world_clock" | "instrument") => {
                Some(LootTags::contains(self.items, bare, &tag, &id))
            }
            _ => None,
        }
    }

    /// `MobEffect.isInstantenous` for a registered effect.
    fn effect_instantaneous(&self, id: &Identifier) -> Option<bool> {
        sunrise_game_data::potions::effect(id.as_str()).map(|effect| effect.instant)
    }

    /// `EnchantmentHelper.selectEnchantment` over the options, `#minecraft:in_enchanting_table` by default.
    fn select_enchantments(
        &self,
        c: &LootCandidate,
        cost: i32,
        options: Option<&HolderSetNode>,
        random: &mut dyn RollRandom,
    ) -> Result<Vec<(String, i32)>, LootError> {
        let enchantments = &self.items.enchantments;
        let pool =
            self.enchantment_pool(options, |e| e.tag("minecraft:in_enchanting_table").to_vec())?;
        let stack = self.resolved(c);
        let Ok(value) = i32::try_from(enchantments.enchantable_of(&stack)) else {
            return Ok(Vec::new());
        };
        let chosen = sunrise_world::enchant_values::select_enchantment(
            random,
            cost,
            value,
            |cost| {
                enchantments
                    .available_results(self.items, cost, &stack.item, &pool)
                    .into_iter()
                    .map(|pick| {
                        let weight = enchantments.get(&pick.0).map_or(0, |e| e.weight);
                        (pick, weight)
                    })
                    .collect()
            },
            |last, next| enchantments.compatible(&last.0, &next.0),
        )?;
        Ok(chosen
            .into_iter()
            .map(|(id, level)| (id.to_string(), i32::try_from(level).unwrap_or(i32::MAX)))
            .collect())
    }

    /// `EnchantRandomlyFunction`'s options with their level ranges; a book skips the support check.
    fn random_enchant_options(
        &self,
        c: &LootCandidate,
        options: Option<&HolderSetNode>,
        only_compatible: bool,
    ) -> Result<Vec<(String, i32, i32)>, LootError> {
        let enchantments = &self.items.enchantments;
        let pool = self.enchantment_pool(options, |e| {
            e.list.iter().map(|e| Arc::clone(&e.id)).collect()
        })?;
        let item = c.item();
        let check_support = only_compatible && item != BOOK;
        let mut out = Vec::with_capacity(pool.len());
        for id in pool {
            let definition = enchantments
                .get(&id)
                .ok_or_else(|| LootError::Effect(format!("unknown enchantment {id}")))?;
            if check_support && !enchantments.can_enchant(self.items, &id, item) {
                continue;
            }
            let max = i32::try_from(definition.max_level).unwrap_or(i32::MAX);
            out.push((id.to_string(), 1, max));
        }
        Ok(out)
    }

    /// `ItemStack.getComponents`: the prototype with the stack's patch over it.
    fn stack_components(&self, s: &dyn LootStackAccess) -> Result<Compound, LootError> {
        let stack = self.from_view(s)?.into_item_stack(self.items);
        Ok(crate::item_data::effective_components(&stack, self.items))
    }

    fn item_prototype(&self, item: &str) -> Option<&Compound> {
        self.items.component_defaults.get(item)
    }

    /// The tool's components: its prototype, its enchantments and, for a resident stack, its own patch.
    fn tool_components(
        &self,
        tool: &dyn LootToolAccess,
        extra: Option<&dyn LootAbilityTool>,
    ) -> Result<Compound, LootError> {
        let mut components = self
            .items
            .component_defaults
            .get(tool.item_id())
            .cloned()
            .unwrap_or_default();
        let levels: Vec<_> = (0..).map_while(|i| tool.enchantment_at(i)).collect();
        if !levels.is_empty() {
            components.insert(
                ENCHANTMENTS.into(),
                Tag::compound(levels.into_iter().map(|(id, level)| (id, Tag::Int(level)))),
            );
        }
        let Some(ability) = extra else {
            return Ok(components);
        };
        if let Some((_, Some(damage))) = ability.resident_scalars() {
            components.insert(
                "minecraft:damage".into(),
                Tag::Int(i32::try_from(damage).unwrap_or(i32::MAX)),
            );
        }
        Ok(match ability.encode_components() {
            Some(patch @ Tag::Compound(_)) => {
                sunrise_world::loot::copy::components_with_patch(Some(&components), Some(&patch))
            }
            _ => components,
        })
    }

    /// A fresh candidate carrying everything the view reads.
    fn from_view(&self, view: &dyn LootStackAccess) -> Result<LootCandidate, LootError> {
        let mut c = LootCandidate::from_item(view.item_id(), view.count());
        c.set_components(view.components().to_vec());
        c.set_damage(view.damage());
        c.set_enchantments(view.enchantments().to_vec());
        c.set_potion_id(view.potion().map(str::to_owned));
        c.set_stew_effects(view.stew_effects().to_vec());
        c.set_ominous_amplifier(view.ominous_amplifier());
        c.set_names_values(view.names().to_vec());
        c.set_map(view.map());
        c.set_exploration(view.exploration().map(|map| {
            ApiExplorationMap::new(
                map.destination().to_owned(),
                map.decoration().to_owned(),
                map.zoom(),
                map.search_radius(),
                map.skip_existing_chunks(),
            )
        }));
        Ok(c)
    }

    /// `SetContainerContents`: the list's position is a container slot.
    fn set_contents(
        &self,
        c: &mut LootCandidate,
        component: ContainerComponent,
        contents: Vec<LootCandidate>,
    ) -> Result<(), LootError> {
        let stacks = contents
            .into_iter()
            .zip(0..)
            .map(|(inner, slot)| (slot, inner.into_item_stack(self.items)))
            .collect();
        self.write_contents(c, component, stacks)
    }

    /// `ModifyContainerContents`: each stored stack runs through `modify`, then `ItemStack.limitSize`.
    fn modify_contents(
        &self,
        c: &mut LootCandidate,
        component: ContainerComponent,
        modify: &mut dyn FnMut(LootCandidate) -> Result<LootCandidate, LootError>,
    ) -> Result<(), LootError> {
        if c.count() <= 0 || c.item() == AIR {
            return Ok(());
        }
        let Some(entries) = self.contents_of(&self.resolved(c), component) else {
            return Ok(());
        };
        let mut modified = Vec::with_capacity(entries.len());
        for (slot, inner) in entries {
            let mut next = modify(LootCandidate::from_stack(inner))?;
            let max = next.max_stack_view(self.items);
            if next.count() > max {
                next.set_signed_count(max);
            }
            modified.push((slot, next.into_item_stack(self.items)));
        }
        self.write_contents(c, component, modified)
    }

    fn slot_contents(
        &self,
        view: &dyn LootStackAccess,
        component: ContainerComponent,
    ) -> Result<Vec<LootCandidate>, LootError> {
        let stack = self.from_view(view)?.into_item_stack(self.items);
        Ok(self
            .contents_of(&stack, component)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, inner)| LootCandidate::from_stack(inner))
            .collect())
    }
}

/// `LootSequences` over the world's `RandomSequences`: a draw on a sequence marks the saved data as vanilla's wrapper does.
pub struct SequencePool<'a> {
    sequences: &'a mut RandomSequences,
    world_seed: i64,
}

impl<'a> SequencePool<'a> {
    pub fn new(sequences: &'a mut RandomSequences, world_seed: i64) -> Self {
        Self {
            sequences,
            world_seed,
        }
    }
}

impl LootSequences for SequencePool<'_> {
    fn sequence(&mut self, id: &Identifier) -> &mut dyn RollRandom {
        self.sequences.get(id.as_str(), self.world_seed)
    }
}
