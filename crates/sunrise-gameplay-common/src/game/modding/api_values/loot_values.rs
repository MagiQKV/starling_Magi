//! Borrowed loot views and editors at the guarded game boundary. No inventory count rules apply.
use mod_api::__private::{
    LootBlockProperties, LootDamageAccess, LootEntityAccess, LootLevelAccess, LootParamsParts,
    LootStackAccess,
};
use sunrise_core::{equipment_slot::EquipmentSlot, nbt::Tag};
use sunrise_world::loot as engine;
use sunrise_world::loot::access::{
    BlockFacts, DamageFacts, EntityKindFacts, LootEntityFacts, LootError, LootFacts,
    LootLevelReads, LootRegistries, WeatherFacts,
};
use sunrise_world::rows::RowRegistry;

/// The mod view's operands for one K-P1 roll: every supplied fact resolved against the generation's rows once.
pub struct LootParamRows<'c> {
    facts: &'c LootFacts<'c>,
    this: Option<EntityRow<'c>>,
    last_damage_player: Option<EntityRow<'c>>,
    interacting: Option<EntityRow<'c>>,
    damage: Option<DamageRow<'c>>,
    level: LevelRow<'c>,
    block: Option<(BlockFacts<'c>, StateValues<'c>)>,
    block_entity: Option<Tag>,
    queried_table_id: Option<&'c str>,
    queried_stack: Option<&'c dyn LootStackAccess>,
}

impl<'c> LootParamRows<'c> {
    /// A row with no id in this generation refuses the call before any rule runs.
    pub fn new(
        facts: &'c LootFacts<'c>,
        rows: &'c dyn LootRegistries,
        reads: &'c dyn LootLevelReads,
    ) -> Result<Self, LootError> {
        let entity = |facts: Option<LootEntityFacts<'c>>| {
            facts.map(|facts| EntityRow::new(facts, rows)).transpose()
        };
        Ok(Self {
            facts,
            this: entity(facts.this)?,
            last_damage_player: entity(facts.last_damage_player)?,
            interacting: entity(facts.interacting)?,
            damage: facts
                .damage
                .map(|damage| DamageRow::new(damage, rows))
                .transpose()?,
            level: LevelRow::new(reads),
            block: facts
                .block
                .map(|block| (block, StateValues(block.properties))),
            block_entity: facts
                .block
                .and_then(|block| block.entity)
                .map(|entity| Tag::Compound(entity.compound().clone())),
            queried_table_id: None,
            queried_stack: None,
        })
    }

    /// The first-wins queried table id and the queried stack the root roll carries beside its facts.
    #[must_use]
    pub fn with_query(
        mut self,
        table_id: Option<&'c str>,
        stack: Option<&'c dyn LootStackAccess>,
    ) -> Self {
        self.queried_table_id = table_id;
        self.queried_stack = stack;
        self
    }
}

/// Adapt the roll's resolved facts by borrow, never converting an operand the mod does not read.
pub fn loot_params<'a>(rows: &'a LootParamRows<'_>) -> mod_api::LootParamsView<'a> {
    let facts = rows.facts;
    mod_api::LootParamsView::new(
        LootParamsParts {
            queried_table_id: rows.queried_table_id,
            queried_stack: rows.queried_stack.map(|stack| {
                (
                    stack,
                    queried_inventory_view
                        as fn(&dyn LootStackAccess) -> Option<mod_api::ItemStackView<'_>>,
                )
            }),
            entity: lend(&rows.this),
            last_damage_player: lend(&rows.last_damage_player),
            interacting_entity: lend(&rows.interacting),
            damage: rows
                .damage
                .as_ref()
                .map(|damage| damage as &dyn LootDamageAccess),
            tool: facts.tool,
            block: rows.block.as_ref().map(|(block, values)| {
                mod_api::LootBlockView::new(block.definition.id().as_str(), values)
            }),
            biome: None,
            origin: facts.origin.map(|origin| [origin.x, origin.y, origin.z]),
            block_entity: rows.block_entity.as_ref(),
            level: Some(&rows.level),
            luck: facts.luck,
        },
        sunrise_sim::api_text::captured_text,
    )
}

fn lend<'a>(row: &'a Option<EntityRow<'_>>) -> Option<&'a dyn LootEntityAccess> {
    row.as_ref().map(|row| row as &dyn LootEntityAccess)
}

/// `EquipmentSlot.VALUES` order, as loot data names the slots.
const EQUIPMENT_SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];

/// The id `row` names in `registry`; a row with no id is a producer fault that refuses the call.
fn id_of(rows: &dyn LootRegistries, registry: RowRegistry, row: u32) -> Result<&str, LootError> {
    rows.id_of(registry, row)
        .map(|id| id.as_str())
        .ok_or_else(|| {
            LootError::Registered(format!(
                "registry {} row {row} has no id in this generation",
                registry.0
            ))
        })
}

/// One entity operand as the mod view reads it: its facts, its type id and its vehicle chain.
struct EntityRow<'c> {
    kind: &'c str,
    facts: LootEntityFacts<'c>,
    vehicle: Option<Box<EntityRow<'c>>>,
}
impl<'c> EntityRow<'c> {
    fn new(facts: LootEntityFacts<'c>, rows: &'c dyn LootRegistries) -> Result<Self, LootError> {
        let vehicle = match facts.lazy.vehicle() {
            Some(vehicle) => Some(Box::new(Self::new(vehicle, rows)?)),
            None => None,
        };
        Ok(Self {
            kind: id_of(rows, RowRegistry::ENTITY_TYPE, facts.row.0)?,
            facts,
            vehicle,
        })
    }

    fn kind_facts(&self) -> EntityKindFacts<'c> {
        self.facts.lazy.kind_facts()
    }
}
impl LootEntityAccess for EntityRow<'_> {
    fn kind(&self) -> &str {
        self.kind
    }
    fn living(&self) -> bool {
        self.kind_facts().living
    }
    fn on_fire(&self) -> bool {
        self.facts.flags.on_fire
    }
    fn baby(&self) -> bool {
        self.facts.flags.baby
    }
    fn vehicle(&self) -> Option<&dyn LootEntityAccess> {
        self.vehicle
            .as_deref()
            .map(|vehicle| vehicle as &dyn LootEntityAccess)
    }
    fn cube_size(&self) -> Option<i32> {
        self.kind_facts().cube_size
    }
    fn sheep(&self) -> Option<(&str, bool)> {
        self.kind_facts().sheep
    }
    fn captain(&self) -> Option<bool> {
        self.kind_facts().captain
    }
    fn frog_variant(&self) -> Option<&str> {
        self.kind_facts().frog_variant
    }
    fn chicken_variant(&self) -> Option<&str> {
        self.kind_facts().chicken_variant
    }
    fn powered(&self) -> bool {
        self.kind_facts().powered
    }
    fn equipment(&self, slot: &str) -> Option<&dyn LootStackAccess> {
        let at = EQUIPMENT_SLOTS.iter().position(|name| *name == slot)?;
        self.facts.lazy.equipment(EquipmentSlot::ALL[at])
    }
    fn equipment_at(&self, index: usize) -> Option<(&str, &dyn LootStackAccess)> {
        EQUIPMENT_SLOTS
            .iter()
            .zip(EquipmentSlot::ALL)
            .filter_map(|(name, slot)| Some((*name, self.facts.lazy.equipment(slot)?)))
            .nth(index)
    }
}

/// The damage operand: its type id and the entities it names.
struct DamageRow<'c> {
    kind: &'c str,
    source: Option<EntityRow<'c>>,
    direct: Option<EntityRow<'c>>,
}
impl<'c> DamageRow<'c> {
    fn new(facts: DamageFacts<'c>, rows: &'c dyn LootRegistries) -> Result<Self, LootError> {
        Ok(Self {
            kind: id_of(rows, RowRegistry::DAMAGE_TYPE, facts.row.0)?,
            source: facts
                .causing
                .map(|entity| EntityRow::new(entity, rows))
                .transpose()?,
            direct: facts
                .direct
                .map(|entity| EntityRow::new(entity, rows))
                .transpose()?,
        })
    }
}
impl LootDamageAccess for DamageRow<'_> {
    fn kind(&self) -> &str {
        self.kind
    }
    fn source(&self) -> Option<&dyn LootEntityAccess> {
        lend(&self.source)
    }
    fn direct(&self) -> Option<&dyn LootEntityAccess> {
        lend(&self.direct)
    }
}

/// The level operand: the reads' dimension, times and weather.
struct LevelRow<'c> {
    dimension: &'c str,
    game_time: i64,
    day_time: i64,
    weather: WeatherFacts,
}
impl<'c> LevelRow<'c> {
    fn new(reads: &'c dyn LootLevelReads) -> Self {
        let level = reads.level();
        Self {
            dimension: level.id.as_str(),
            game_time: level.game_time,
            day_time: level.day_time,
            weather: reads.weather(),
        }
    }
}
impl LootLevelAccess for LevelRow<'_> {
    fn dimension(&self) -> &str {
        self.dimension
    }
    fn game_time(&self) -> i64 {
        self.game_time
    }
    fn day_time(&self) -> i64 {
        self.day_time
    }
    fn raining(&self) -> bool {
        self.weather.raining
    }
    fn thundering(&self) -> bool {
        self.weather.thundering
    }
}

/// The block state's serialized values, as `LootBlockView` reads them.
struct StateValues<'c>(&'c [(&'c str, &'c str)]);
impl LootBlockProperties for StateValues<'_> {
    fn property(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(property, _)| *property == name)
            .map(|&(_, value)| value)
    }
}

fn encode_loot_name(
    text: &mod_api::text::Text,
) -> Result<serde_json::Value, mod_api::TextFormError> {
    sunrise_sim::api_text::to_serialized_engine(text).map(|text| text.component())
}

/// Borrow one raw loot candidate without converting it to an owned API stack.
pub fn loot_stack_view(stack: &dyn engine::LootStackAccess) -> mod_api::LootStackView<'_> {
    mod_api::LootStackView::new(stack, sunrise_sim::api_text::captured_text)
}

/// Borrow the evaluator's live candidate for one function invocation.
pub fn loot_stack_editor(
    stack: &mut dyn engine::LootStackEditAccess,
) -> mod_api::LootStackEditor<'_> {
    mod_api::LootStackEditor::new(
        stack,
        sunrise_sim::api_text::captured_text,
        encode_loot_name,
    )
}

/// Borrow the evaluator's live generated loot list for one global modifier invocation.
pub fn loot_list(stacks: &mut dyn engine::LootListAccess) -> mod_api::LootList<'_> {
    mod_api::LootList::new(
        stacks,
        sunrise_sim::api_text::captured_text,
        encode_loot_name,
    )
}

/// The damage component the ordered patch leaves on a stack of base damage `base`, read as
/// `LootCandidate::write_component` writes it. Merely reading these scalars must not
/// materialize the rest of the patch.
fn queried_damage(
    base: u32,
    components: &[(String, Option<sunrise_core::nbt::Tag>)],
) -> Option<u32> {
    let mut damage = base;
    let mut explicit = false;
    for (id, value) in components {
        match (id.as_str(), value) {
            ("minecraft:damage", None) | ("!minecraft:damage", Some(_)) => {
                damage = 0;
                explicit = false;
            }
            ("minecraft:damage", Some(tag)) => {
                damage = sunrise_world::datafix::dynamic::as_int(Some(tag), 0).max(0) as u32;
                explicit = true;
            }
            _ => {}
        }
    }
    (damage > 0 || explicit).then_some(damage)
}

fn queried_inventory_view(stack: &dyn LootStackAccess) -> Option<mod_api::ItemStackView<'_>> {
    let item = mod_api::__private::item_key(stack.item_id())?;
    let count = std::num::NonZeroU32::new(u32::try_from(stack.count()).ok()?)?;
    let damage = queried_damage(u32::try_from(stack.damage()).ok()?, stack.components());
    Some(mod_api::ItemStackView::queried_loot(
        (item, count, damage),
        stack,
        project_queried_stack,
    ))
}

fn project_queried_stack(
    stack: &dyn LootStackAccess,
    metadata: super::StackReadMetadata,
) -> Option<mod_api::ItemStack> {
    let items = sunrise_items::items::Items::default();
    let tags = empty_tags();
    let registries = sunrise_items::loot_caps::ItemRegistries::bind(&tags);
    let caps = sunrise_items::loot_caps::ItemCaps::new(&items, &registries);
    let mut candidate = sunrise_world::loot::access::LootItems::from_stack(
        &caps,
        sunrise_items::items::ItemStack::new(stack.item_id(), stack.count().max(0) as u32),
    );
    let edit = sunrise_world::loot::access::LootItems::edit(&caps, &mut candidate);
    edit.set_count(stack.count());
    if stack.damage() != 0 {
        edit.set_damage(stack.damage());
    }
    if !stack.enchantments().is_empty() {
        edit.set_enchantments(stack.enchantments().to_vec());
    }
    if let Some(potion) = stack.potion() {
        edit.set_potion_id(Some(potion.to_owned()));
    }
    if stack.map() {
        edit.set_map(true);
    }
    if let Some(amp) = stack.ominous_amplifier() {
        edit.set_ominous_amplifier(Some(amp));
    }
    if !stack.stew_effects().is_empty() {
        edit.set_stew_effects(stack.stew_effects().to_vec());
    }
    for (id, value) in stack.names() {
        edit.set_name_value(id.clone(), value.clone());
    }
    for (id, value) in stack.components() {
        edit.push_component(id.clone(), value.clone());
    }
    let materialized = sunrise_world::loot::access::LootItems::into_stack(&caps, candidate);
    super::project_stack(&materialized, metadata).ok()
}

/// A generation that names no rows or tags, for borrowed projections that never resolve one.
fn empty_tags() -> sunrise_game_data::tags::TagGeneration {
    sunrise_game_data::tags::TagGeneration::bind_with_rows(
        std::iter::empty(),
        &sunrise_game_data::tags::TagSources::default(),
    )
}

pub fn dispatch_loot_ability(
    tool: &dyn engine::LootAbilityTool,
    ability: &str,
    tags: &dyn engine::LootTags,
    holds: &mut bool,
) {
    if tool.is_empty()
        || !mod_api::__private::item_listens(mod_api::HookId::CanPerformAction, tool.item_id())
    {
        return;
    }
    let tags = crate::game::loot_tags::LootTags(tags);
    let context = mod_api::ItemAbilityContext::new(&tags);
    let Some((count, damage)) = tool.resident_scalars() else {
        return;
    };
    let Some(key) = mod_api::__private::item_key(tool.item_id()) else {
        return;
    };
    let project = |metadata| super::projected_stack(metadata, tool.encode_components()).ok();
    mod_api::dispatch_can_perform_action(
        &context,
        mod_api::__private::CanPerformActionCall {
            stack: mod_api::ItemStackView::resident((key, count, damage), &project),
            ability,
            can_perform: holds,
        },
    );
}

#[cfg(test)]
pub(crate) mod candidate_list {
    use sunrise_items::{
        LootCandidate,
        items::{ItemStack, Items},
        loot_caps::{ItemCaps, ItemRegistries},
    };
    use sunrise_world::loot::{
        LootListAccess, LootStackAccess, LootStackEditAccess, access::LootItems,
    };

    /// A live output list over resident candidates, as the items evaluator lends one to a global modifier.
    #[derive(Default)]
    pub(crate) struct CandidateList(pub(crate) Vec<LootCandidate>);

    impl CandidateList {
        pub(crate) fn candidate(item_id: &str) -> LootCandidate {
            let items = Items::default();
            let tags = super::empty_tags();
            let registries = ItemRegistries::bind(&tags);
            ItemCaps::new(&items, &registries).from_stack(ItemStack::new(item_id, 1))
        }
    }

    impl LootListAccess for CandidateList {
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
            self.0.push(Self::candidate(item_id));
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
            self.0.insert(index, Self::candidate(item_id));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The borrowed scalar matches materializing ordered writes and removals over base damage.
    #[test]
    fn borrowed_damage_matches_materialization_of_ordered_writes() {
        use sunrise_core::nbt::Tag;
        use sunrise_world::loot::access::LootItems;
        let items = sunrise_items::items::Items::default();
        let tags = empty_tags();
        let registries = ItemRegistries::bind(&tags);
        let caps = sunrise_items::loot_caps::ItemCaps::new(&items, &registries);
        let removal = || Tag::Compound(Default::default());
        let write = |value| ("minecraft:damage".to_owned(), Some(Tag::Int(value)));
        let cases: [(u32, Vec<(String, Option<Tag>)>); 5] = [
            (0, vec![write(19)]),
            (7, vec![write(19)]),
            (7, vec![write(19), ("minecraft:damage".into(), None)]),
            (
                7,
                vec![("!minecraft:damage".into(), Some(removal())), write(3)],
            ),
            (0, vec![write(0)]),
        ];
        for (base, components) in cases {
            let borrowed = queried_damage(base, &components);
            let mut candidate =
                caps.from_stack(sunrise_items::items::ItemStack::new("minecraft:stick", 1));
            let edit = caps.edit(&mut candidate);
            edit.set_damage(base as i32);
            for (id, value) in &components {
                edit.push_component(id.clone(), value.clone());
            }
            let stack = caps.into_stack(candidate);
            assert_eq!(
                borrowed.unwrap_or(0),
                stack.damage,
                "base {base}, patch {components:?}"
            );
        }
        assert_eq!(queried_damage(0, &[write(19)]), Some(19));
        assert_eq!(queried_damage(0, &[write(0)]), Some(0));
        assert_eq!(
            queried_damage(0, &[write(19), ("minecraft:damage".into(), None)]),
            None
        );
    }
    include!("loot_tags_tests.rs");
    use mod_api::{
        Hooks, LootStackEditError, LootStackEditor, LootTypeContext, ModEntry,
        ModLootConditionCodec, ModLootFunction, ModLootFunctionCodec,
    };
    use std::sync::Arc;
    use sunrise_core::{geometry::Vec3, position::BlockPos, random::LegacyRandom};
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    use sunrise_items::loot_caps::ItemRegistries;
    use sunrise_world::loot::access::{
        BlockPropertyKind, ClockLayout, ClockValues, EffectFacts, EntityFlagFacts, EnvAttr,
        EnvValue, HolderSetRef, LevelFacts, LootBlockDefinition, LootEffectsRead, LootEntityReads,
        LootNbtRead, LootSlotSource, ParamSet, RegisteredCall, SlotRange,
    };
    use sunrise_world::rows::{BlockRow, DamageTypeRow, EntityTypeRow};

    fn typed(kind: &str, data: &serde_json::Value) -> serde_json::Value {
        let mut entry = data.clone();
        if let Some(object) = entry.as_object_mut() {
            object.insert("type".into(), serde_json::Value::String(kind.into()));
        }
        entry
    }
    /// A generation naming the given entity and damage type ids, in row order.
    fn generation(entities: &[&str], damages: &[&str]) -> TagGeneration {
        let rows = [
            (RowRegistry::ENTITY_TYPE, entities),
            (RowRegistry::DAMAGE_TYPE, damages),
        ]
        .into_iter()
        .flat_map(|(registry, names)| {
            names
                .iter()
                .enumerate()
                .map(move |(row, name)| (registry, *name, row as u32))
        });
        let source = |names: &[&str]| RegistrySource {
            ids: names
                .iter()
                .map(|name| mod_api::Identifier::parse(name).unwrap())
                .collect(),
            tags: Vec::new(),
        };
        TagGeneration::bind_with_rows(
            rows,
            &TagSources {
                entity_type: source(entities),
                damage_type: source(damages),
                ..TagSources::default()
            },
        )
    }
    struct NoBlock(mod_api::Identifier);
    impl LootBlockDefinition for NoBlock {
        fn id(&self) -> &mod_api::Identifier {
            &self.0
        }
        fn property(&self, _: &str) -> Option<BlockPropertyKind<'_>> {
            None
        }
    }
    struct Reads {
        clocks: ClockValues,
        level: mod_api::Identifier,
        block: NoBlock,
    }
    impl Reads {
        fn new() -> Self {
            let layout = ClockLayout::builtin();
            let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
            Self {
                clocks: ClockValues::new(layout, totals).unwrap(),
                level: mod_api::Identifier::parse("test:level").unwrap(),
                block: NoBlock(mod_api::Identifier::parse("minecraft:air").unwrap()),
            }
        }
    }
    impl LootLevelReads for Reads {
        fn level(&self) -> LevelFacts<'_> {
            LevelFacts {
                id: &self.level,
                game_time: 17,
                day_time: -3,
            }
        }
        fn clocks(&self) -> &ClockValues {
            &self.clocks
        }
        fn weather(&self) -> WeatherFacts {
            WeatherFacts {
                raining: true,
                thundering: false,
            }
        }
        fn block(&self, _: BlockPos) -> BlockFacts<'_> {
            BlockFacts {
                block: BlockRow(0),
                properties: &[],
                definition: &self.block,
                entity: None,
            }
        }
        fn biome_in(&self, _: BlockPos, _: HolderSetRef) -> bool {
            false
        }
        fn env(&self, _: EnvAttr, _: Vec3) -> EnvValue {
            EnvValue::Bool(false)
        }
        fn storage(&self, _: &mod_api::Identifier) -> Option<&dyn LootNbtRead> {
            None
        }
        fn score(&self, _: &str, _: &str) -> Option<i32> {
            None
        }
    }
    struct Quiet;
    impl LootEffectsRead for Quiet {
        fn effect(&self, _: &mod_api::Identifier) -> Option<EffectFacts> {
            None
        }
    }
    impl LootSlotSource for Quiet {
        fn stack(&self, _: i32) -> Option<&dyn LootStackAccess> {
            None
        }
    }
    /// One entity's owner-side reads: its sheep facts, held item and mount.
    struct Beast {
        row: EntityTypeRow,
        kind: EntityKindFacts<'static>,
        mainhand: Option<sunrise_items::LootCandidate>,
        mount: Option<Box<Beast>>,
    }
    impl Beast {
        fn new(row: u32) -> Self {
            Self {
                row: EntityTypeRow(row),
                kind: EntityKindFacts::default(),
                mainhand: None,
                mount: None,
            }
        }
        fn facts(&self) -> LootEntityFacts<'_> {
            LootEntityFacts {
                row: self.row,
                uuid: [0; 4],
                pos: Vec3::new(0.0, 0.0, 0.0),
                flags: EntityFlagFacts::default(),
                lazy: self,
            }
        }
    }
    impl LootEntityReads for Beast {
        fn kind_facts(&self) -> EntityKindFacts<'_> {
            self.kind
        }
        fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
            if slot != EquipmentSlot::MainHand {
                return None;
            }
            self.mainhand
                .as_ref()
                .map(|held| held as &dyn LootStackAccess)
        }
        fn effects(&self) -> &dyn LootEffectsRead {
            &Quiet
        }
        fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
            self.mount.as_deref().map(Beast::facts)
        }
        fn passenger(&self) -> Option<LootEntityFacts<'_>> {
            None
        }
        fn targeted(&self) -> Option<LootEntityFacts<'_>> {
            None
        }
        fn nbt(&self) -> Option<&dyn LootNbtRead> {
            None
        }
        fn slots(&self, _: SlotRange) -> &dyn LootSlotSource {
            &Quiet
        }
        fn team(&self) -> Option<&str> {
            None
        }
        fn score(&self, _: &str) -> Option<i32> {
            None
        }
    }
    fn apply_type(
        kind: &str,
        data: &serde_json::Value,
        facts: &LootFacts<'_>,
        stack: &mut sunrise_items::LootCandidate,
        generation: &TagGeneration,
    ) {
        let rules = crate::game::loot_types::registry();
        if !rules.contains(kind, true) {
            return;
        }
        let rule = rules
            .decode_function(kind, &typed(kind, data))
            .unwrap()
            .rule;
        let (registries, reads) = (ItemRegistries::bind(generation), Reads::new());
        let mut random = LegacyRandom::new(0);
        let _ = rule.apply(
            RegisteredCall {
                facts,
                rows: &registries,
                reads: &reads,
                stream: &mut random,
            },
            stack,
        );
    }
    fn test_type(
        kind: &str,
        data: &serde_json::Value,
        facts: &LootFacts<'_>,
        holds: &mut bool,
        generation: &TagGeneration,
    ) {
        let rules = crate::game::loot_types::registry();
        if !rules.contains(kind, false) {
            return;
        }
        let rule = rules
            .decode_condition(kind, &typed(kind, data))
            .unwrap()
            .rule;
        let (registries, reads) = (ItemRegistries::bind(generation), Reads::new());
        let mut random = LegacyRandom::new(0);
        *holds = rule
            .test(RegisteredCall {
                facts,
                rows: &registries,
                reads: &reads,
                stream: &mut random,
            })
            .unwrap();
    }
    use mod_platform::testing::with_mods;
    use sunrise_core::nbt::Tag;
    fn stack() -> sunrise_items::LootCandidate {
        use sunrise_world::loot::access::LootItems;
        let items = sunrise_items::items::Items::default();
        let tags = empty_tags();
        let registries = ItemRegistries::bind(&tags);
        let caps = sunrise_items::loot_caps::ItemCaps::new(&items, &registries);
        let mut candidate =
            caps.from_stack(sunrise_items::items::ItemStack::new("minecraft:stick", 1));
        let edit = caps.edit(&mut candidate);
        edit.set_count(-7);
        edit.set_damage(-3);
        edit.set_map(true);
        edit.set_ominous_amplifier(Some(2));
        edit.push_component("test:array".into(), Some(Tag::ByteArray(vec![7])));
        edit.push_component("test:byte".into(), Some(Tag::Byte(7)));
        candidate
    }
    fn context() -> LootFacts<'static> {
        LootFacts {
            set: ParamSet::default(),
            origin: None,
            this: None,
            interacting: None,
            target: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: None,
            tool_extra: None,
            explosion_radius: None,
            block: None,
            enchantment_level: None,
            enchantment_active: None,
            container: None,
            luck: 1.5,
        }
    }

    struct Facts;
    #[mod_api::__subscriptions]
    impl Hooks for Facts {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.register_loot_condition_type(
                &mod_api::Identifier::parse("facts:read").unwrap(),
                Facts,
            );
        }
    }
    impl ModLootConditionCodec for Facts {
        fn decode(
            &self,
            _: &serde_json::Value,
        ) -> Result<std::sync::Arc<dyn mod_api::ModLootCondition>, String> {
            Ok(std::sync::Arc::new(Facts))
        }
    }
    impl mod_api::ModLootCondition for Facts {
        fn test(&self, context: &mut dyn LootTypeContext) -> Result<bool, String> {
            let params = context.params();
            let victim = params.entity().unwrap();
            assert_eq!(victim.vehicle().unwrap().kind(), "minecraft:boat");
            assert_eq!(victim.sheep(), Some(("red", true)));
            assert!(victim.cube_size().is_none());
            let candidate = victim.equipment("mainhand").unwrap();
            assert_eq!(candidate.item_id(), "minecraft:stick");
            assert_eq!(
                (candidate.count(), candidate.damage(), candidate.map()),
                (-7, -3, true)
            );
            let mut edits = candidate.components();
            assert_eq!(
                edits.next(),
                Some(("test:array", Some(&Tag::ByteArray(vec![7]))))
            );
            assert_eq!(edits.next(), Some(("test:byte", None)));
            assert!(victim.equipment("offhand").is_none());
            let damage = params.damage().unwrap();
            assert_eq!(damage.source().unwrap().kind(), "minecraft:skeleton");
            assert_eq!(damage.direct().unwrap().kind(), "minecraft:arrow");
            assert_eq!(params.origin(), Some([1.0, 2.0, 3.0]));
            let level = params.level().unwrap();
            assert_eq!(
                (level.dimension(), level.game_time(), level.day_time()),
                ("test:level", 17, -3)
            );
            assert!(level.raining() && !level.thundering());
            assert!(params.block_entity().is_none());
            assert_eq!(
                params.interacting_entity().map(|entity| entity.kind()),
                Some("minecraft:player")
            );
            assert!(params.tool().is_none());
            assert!(params.block().is_none());
            Ok(true)
        }
    }

    #[test]
    fn loot_params_lend_only_supplied_facts_without_drawing() {
        let mut victim = Beast::new(0);
        victim.kind.sheep = Some(("red", true));
        victim.mount = Some(Box::new(Beast::new(1)));
        let mut equipment = stack();
        sunrise_world::loot::LootStackEditAccess::set_components(
            &mut equipment,
            vec![
                ("test:array".into(), Some(Tag::ByteArray(vec![7]))),
                ("test:byte".into(), None),
            ],
        );
        victim.mainhand = Some(equipment);
        let (actor, source, direct) = (Beast::new(4), Beast::new(2), Beast::new(3));
        let facts = LootFacts {
            origin: Some(Vec3::new(1.0, 2.0, 3.0)),
            this: Some(victim.facts()),
            interacting: Some(actor.facts()),
            damage: Some(DamageFacts {
                row: DamageTypeRow(0),
                direct: Some(direct.facts()),
                causing: Some(source.facts()),
                source_pos: None,
            }),
            ..context()
        };
        let generation = generation(
            &[
                "minecraft:sheep",
                "minecraft:boat",
                "minecraft:skeleton",
                "minecraft:arrow",
                "minecraft:player",
            ],
            &["minecraft:arrow"],
        );
        with_mods(vec![ModEntry::new("facts", Box::new(Facts))].into(), || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            let mut holds = false;
            test_type(
                "facts:read",
                &serde_json::json!({}),
                &facts,
                &mut holds,
                &generation,
            );
            assert!(holds);
        });
    }

    struct Edit;
    #[mod_api::__subscriptions]
    impl Hooks for Edit {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.register_loot_function_type(&mod_api::Identifier::parse("edit:edit").unwrap(), Edit);
        }
    }
    impl ModLootFunctionCodec for Edit {
        fn decode(
            &self,
            _: &serde_json::Value,
        ) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
            Ok(std::sync::Arc::new(Edit))
        }
    }
    impl ModLootFunction for Edit {
        fn apply(
            &self,
            stack: &mut LootStackEditor<'_>,
            context: &mut dyn LootTypeContext,
        ) -> Result<(), String> {
            assert_eq!(context.params().luck(), 1.5);
            {
                let view = stack.view();
                assert_eq!(view.count(), -7);
                let mut components = view.components();
                assert_eq!(
                    components.next(),
                    Some(("test:array", Some(&Tag::ByteArray(vec![7]))))
                );
                assert_eq!(components.next(), Some(("test:byte", Some(&Tag::Byte(7)))));
                assert_eq!(components.next(), None);
            }
            stack.set_count(-12);
            stack.remove_component("test:array")?;
            stack.push_component("test:array", Tag::List(vec![Tag::Int(7)]))?;
            stack.push_component("test:array", Tag::ByteArray(vec![8]))?;
            Ok(())
        }
    }
    #[test]
    fn loot_type_preserves_signed_candidates_and_ordered_nbt() {
        super::super::prepare_stack_boundary_tests();
        let mut output = stack();
        with_mods(vec![ModEntry::new("edit", Box::new(Edit))].into(), || {
            super::super::prepare_stack_boundary_tests();
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            super::super::resolve_stack_boundary_test_items();
            apply_type(
                "edit:edit",
                &serde_json::json!({}),
                &context(),
                &mut output,
                &generation(&[], &[]),
            );
        });
        assert_eq!(output.count(), -12);
        assert_eq!(output.damage(), -3);
        assert!(output.map());
        assert_eq!(
            output.components(),
            &[
                ("test:array".into(), Some(Tag::ByteArray(vec![7]))),
                ("test:byte".into(), Some(Tag::Byte(7))),
                ("test:array".into(), None),
                ("test:array".into(), Some(Tag::List(vec![Tag::Int(7)]))),
                ("test:array".into(), Some(Tag::ByteArray(vec![8]))),
            ]
        );
    }
    #[test]
    fn loot_no_subscriber_does_not_convert() {
        super::super::prepare_stack_boundary_tests();
        with_mods(Vec::new().into(), || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            let mut output = stack();
            let before = output.clone();
            let mut holds = false;
            let generation = generation(&[], &[]);
            for _ in 0..1000 {
                apply_type(
                    "edit:edit",
                    &serde_json::json!({}),
                    &context(),
                    &mut output,
                    &generation,
                );
                test_type(
                    "edit:edit",
                    &serde_json::json!({}),
                    &context(),
                    &mut holds,
                    &generation,
                );
            }
            assert_eq!(output.count(), before.count());
            assert_eq!(output.damage(), before.damage());
            assert_eq!(output.components(), before.components());
            assert!(!holds);
        });
    }
    #[test]
    fn loot_patch_depth_matches_the_vanilla_nbt_limit() {
        super::super::prepare_stack_boundary_tests();
        let mut target = stack();
        let mut value = loot_stack_view(&target).to_owned().unwrap();
        let mut tag = Tag::Byte(7);
        for _ in 0..512 {
            tag = Tag::List(vec![tag]);
        }
        value.components = vec![("test:deep".into(), Some(tag))];
        assert!(
            loot_stack_editor(&mut target)
                .replace(value.clone())
                .is_ok()
        );
        let tag = value.components[0].1.take().unwrap();
        value.components[0].1 = Some(Tag::List(vec![tag]));
        assert_eq!(
            loot_stack_editor(&mut target).replace(value),
            Err(LootStackEditError::InvalidPatch)
        );
    }

    #[test]
    fn loot_writeback_keeps_repeated_patch_order() {
        super::super::prepare_stack_boundary_tests();
        let mut value =
            mod_api::LootStack::new(mod_api::__private::item_key("minecraft:stick").unwrap(), -3);
        value.components = vec![
            ("test:value".into(), Some(Tag::Byte(7))),
            ("test:value".into(), Some(Tag::ByteArray(vec![8]))),
        ];
        let mut list = super::candidate_list::CandidateList::default();
        loot_list(&mut list).push(value).unwrap();
        assert_eq!(list.0[0].count(), -3);
        assert_eq!(
            list.0[0].components(),
            vec![
                ("test:value".into(), Some(Tag::Byte(7))),
                ("test:value".into(), Some(Tag::ByteArray(vec![8]))),
            ]
        );
    }
    #[test]
    fn loot_writeback_keeps_component_removals() {
        super::super::prepare_stack_boundary_tests();
        let mut value =
            mod_api::LootStack::new(mod_api::__private::item_key("minecraft:stick").unwrap(), 1);
        value.components = vec![("test:removed".into(), None)];
        let mut list = super::candidate_list::CandidateList::default();
        loot_list(&mut list).push(value).unwrap();
        assert_eq!(list.0[0].components(), [("test:removed".into(), None)]);
    }

    struct ScopedInvalid(std::sync::Arc<std::sync::atomic::AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for ScopedInvalid {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.register_loot_function_type(
                &mod_api::Identifier::parse("invalid:invalid").unwrap(),
                ScopedInvalid(self.0.clone()),
            );
        }
    }
    impl ModLootFunctionCodec for ScopedInvalid {
        fn decode(
            &self,
            _: &serde_json::Value,
        ) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
            Ok(std::sync::Arc::new(ScopedInvalid(self.0.clone())))
        }
    }
    impl ModLootFunction for ScopedInvalid {
        fn apply(
            &self,
            stack: &mut LootStackEditor<'_>,
            _: &mut dyn LootTypeContext,
        ) -> Result<(), String> {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            stack.set_count(-19);
            stack.remove_component("test:array")?;
            stack.push_component("test:array", Tag::ByteArray(vec![9]))?;
            let mut text = mod_api::text::Text::literal("end");
            for _ in 0..513 {
                let mut parent = mod_api::text::Text::literal("");
                parent.children.push(text);
                text = parent;
            }
            assert!(matches!(
                stack.push_name("minecraft:custom_name", &text),
                Err(LootStackEditError::InvalidName(_))
            ));
            let mut deep = Tag::Byte(7);
            for _ in 0..513 {
                deep = Tag::List(vec![deep]);
            }
            assert_eq!(
                stack.push_component("test:deep", deep),
                Err(LootStackEditError::InvalidPatch)
            );
            Err("refused invalid write".into())
        }
    }
    #[test]
    fn loot_scoped_editor_keeps_prior_edits_and_refuses_invalid_writes() {
        super::super::prepare_stack_boundary_tests();
        let mut output = stack();
        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        with_mods(
            vec![ModEntry::new(
                "invalid",
                Box::new(ScopedInvalid(called.clone())),
            )]
            .into(),
            || {
                super::super::prepare_stack_boundary_tests();
                mod_platform::__private::part_tests::install_parts_fixture(
                    mod_api::__private::mods(),
                )
                .unwrap();
                super::super::resolve_stack_boundary_test_items();
                apply_type(
                    "invalid:invalid",
                    &serde_json::json!({}),
                    &context(),
                    &mut output,
                    &generation(&[], &[]),
                );
            },
        );
        assert!(called.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(output.count(), -19);
        assert!(output.names().is_empty());
        assert_eq!(
            output.components(),
            &[
                ("test:array".into(), Some(Tag::ByteArray(vec![7]))),
                ("test:byte".into(), Some(Tag::Byte(7))),
                ("test:array".into(), None),
                ("test:array".into(), Some(Tag::ByteArray(vec![9]))),
            ]
        );
    }
}

#[cfg(test)]
#[path = "loot_query_tests.rs"]
mod query_tests;
