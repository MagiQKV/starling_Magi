//! Direct, owner-scoped adapters for the two loot map-codec registries.
use super::api_values::loot_values::{LootParamRows, loot_params, loot_stack_editor};
#[cfg(test)]
#[path = "loot_types/tests.rs"]
mod tests;
use mod_api::{
    BlockKey, DamageTypeKey, FluidKey, Identifier, ItemKey, ModLootCondition,
    ModLootConditionCodec, ModLootFunction, ModLootFunctionCodec, TagKey, TagMembers, Tags,
};
use std::sync::Arc;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_world::loot::{
    self,
    access::{
        LootError, LootParam, LootRegisteredCondition, LootRegisteredFunction, RegisteredCall,
    },
    bind::{DecodedRule, LootRegistry},
    types::{InvalidBound, RollRandom},
};
use sunrise_world::rows::{RegistryRows, RowRegistry, TagMembership};

fn codecs_from(
    functions: Vec<(String, Arc<dyn ModLootFunctionCodec>)>,
    conditions: Vec<(String, Arc<dyn ModLootConditionCodec>)>,
) -> Codecs {
    Codecs {
        functions: functions
            .into_iter()
            .filter(|(id, _)| !loot::types::is_vanilla_function(id))
            .collect(),
        conditions: conditions
            .into_iter()
            .filter(|(id, _)| {
                !loot::types::is_vanilla_condition(id)
                    && !matches!(
                        id.as_str(),
                        "neoforge:loot_table_id" | "neoforge:can_item_perform_ability"
                    )
            })
            .collect(),
    }
}

fn codecs() -> Codecs {
    let (functions, conditions) = mod_api::__private::loot_type_declarations();
    codecs_from(functions, conditions)
}

/// The same codec table for a K-P1 `LootGeneration::bind`, whose rules run over loot facts and the selected stream.
pub fn registry() -> Arc<dyn LootRegistry> {
    Arc::new(codecs())
}

/// Returns `None` when no non-vanilla mod loot codecs are registered, avoiding map and `Arc` allocations.
pub fn optional_registry() -> Option<Arc<dyn LootRegistry>> {
    let (functions, conditions) = mod_api::__private::loot_type_declarations();
    if functions.is_empty() && conditions.is_empty() {
        return None;
    }
    let codecs = codecs_from(functions, conditions);
    if codecs.functions.is_empty() && codecs.conditions.is_empty() {
        return None;
    }
    Some(Arc::new(codecs))
}

struct Codecs {
    functions: FxHashMap<String, Arc<dyn ModLootFunctionCodec>>, // LOOKUP
    conditions: FxHashMap<String, Arc<dyn ModLootConditionCodec>>, // LOOKUP
}
impl Codecs {
    fn contains(&self, kind: &str, function: bool) -> bool {
        if function {
            self.functions.contains_key(kind)
        } else {
            self.conditions.contains_key(kind)
        }
    }
    fn conditional(&self, kind: &str) -> bool {
        self.functions
            .get(kind)
            .is_none_or(|codec| codec.conditional())
    }
    fn function(
        &self,
        kind: &str,
        data: &serde_json::Value,
    ) -> Result<Arc<dyn ModLootFunction>, String> {
        let codec = self
            .functions
            .get(kind)
            .ok_or_else(|| format!("unknown loot function type {kind}"))?;
        codec.decode(data)
    }
    fn condition(
        &self,
        kind: &str,
        data: &serde_json::Value,
    ) -> Result<Arc<dyn ModLootCondition>, String> {
        let codec = self
            .conditions
            .get(kind)
            .ok_or_else(|| format!("unknown loot condition type {kind}"))?;
        codec.decode(data)
    }
}
impl LootRegistry for Codecs {
    fn contains(&self, kind: &str, function: bool) -> bool {
        Codecs::contains(self, kind, function)
    }
    fn conditional(&self, kind: &str) -> bool {
        Codecs::conditional(self, kind)
    }
    fn decode_function(
        &self,
        kind: &str,
        data: &serde_json::Value,
    ) -> Result<DecodedRule<dyn LootRegisteredFunction>, String> {
        let rule = self.function(kind, data)?;
        let params = rule.referenced_context_params();
        known_params(&params)?;
        Ok(DecodedRule {
            rule: Arc::new(FactsFunction { rule }),
            referenced_params: referenced(&params),
        })
    }
    fn decode_condition(
        &self,
        kind: &str,
        data: &serde_json::Value,
    ) -> Result<DecodedRule<dyn LootRegisteredCondition>, String> {
        let rule = self.condition(kind, data)?;
        let params = rule.referenced_context_params();
        known_params(&params)?;
        Ok(DecodedRule {
            rule: Arc::new(FactsCondition { rule }),
            referenced_params: referenced(&params),
        })
    }
}

fn referenced(params: &[Identifier]) -> Vec<String> {
    params.iter().map(ToString::to_string).collect()
}

/// A name that is no loot context parameter refuses the rule at decode.
fn known_params(params: &[Identifier]) -> Result<(), String> {
    match params
        .iter()
        .find(|param| LootParam::from_id(param.as_str()).is_none())
    {
        Some(param) => Err(format!("references unknown loot context parameter {param}")),
        None => Ok(()),
    }
}

/// A registered function run over K-P1 facts.
struct FactsFunction {
    rule: Arc<dyn ModLootFunction>,
}
impl LootRegisteredFunction for FactsFunction {
    fn apply(
        &self,
        call: RegisteredCall<'_>,
        stack: &mut dyn loot::LootStackEditAccess,
    ) -> Result<(), LootError> {
        let parts = LootParamRows::new(call.facts, call.rows, call.reads)?;
        let mut editor = loot_stack_editor(stack);
        let mut context = FactsContext::new(&parts, call.rows, call.stream);
        let result = self.rule.apply(&mut editor, &mut context);
        context.finish(result)
    }
}

/// A registered condition run over K-P1 facts.
struct FactsCondition {
    rule: Arc<dyn ModLootCondition>,
}
impl LootRegisteredCondition for FactsCondition {
    fn test(&self, call: RegisteredCall<'_>) -> Result<bool, LootError> {
        let parts = LootParamRows::new(call.facts, call.rows, call.reads)?;
        let mut context = FactsContext::new(&parts, call.rows, call.stream);
        let result = self.rule.test(&mut context);
        context.finish(result)
    }
}

struct FactsContext<'c> {
    parts: &'c LootParamRows<'c>,
    random: &'c mut dyn RollRandom,
    tags: RowTags<'c>,
    invalid: Option<InvalidBound>,
}
impl<'c> FactsContext<'c> {
    fn new(
        parts: &'c LootParamRows<'c>,
        rows: &'c dyn RegistryRows,
        random: &'c mut dyn RollRandom,
    ) -> Self {
        Self {
            parts,
            random,
            tags: RowTags(rows),
            invalid: None,
        }
    }
    /// A draw with a bound vanilla's `nextInt` rejects fails the roll with that bound error, whatever the rule returned.
    fn finish<T>(self, result: Result<T, String>) -> Result<T, LootError> {
        match self.invalid {
            Some(error) => Err(LootError::Bound(error)),
            None => result.map_err(LootError::Registered),
        }
    }
}
impl mod_api::LootTypeContext for FactsContext<'_> {
    fn params(&self) -> mod_api::LootParamsView<'_> {
        loot_params(self.parts)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        &self.tags
    }
    fn random(&mut self) -> &mut dyn mod_api::RandomSource {
        self
    }
}
impl mod_api::RandomSource for FactsContext<'_> {
    fn next_int(&mut self) -> i32 {
        self.random.next_int()
    }
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        self.random.next_int_bound(bound).unwrap_or_else(|error| {
            self.invalid.get_or_insert(error);
            0
        })
    }
    fn next_long(&mut self) -> i64 {
        self.random.next_long()
    }
    fn next_float(&mut self) -> f32 {
        self.random.next_float()
    }
    fn next_double(&mut self) -> f64 {
        self.random.next_double()
    }
    fn next_boolean(&mut self) -> bool {
        self.random.next_boolean()
    }
    fn next_gaussian(&mut self) -> f64 {
        self.random.next_gaussian()
    }
}

/// Tag membership answered by the generation's rows; fluid lists stay unavailable because rows hold no fluid registry.
struct RowTags<'c>(&'c dyn RegistryRows);
impl RowTags<'_> {
    fn members<K, T>(
        &self,
        registry: RowRegistry,
        tag: TagKey<T>,
        mut key: impl FnMut(&str) -> Option<K>,
    ) -> TagMembers<K> {
        mod_api::__private::with_tag_name(tag.untyped(), |name| {
            let Some(tag) = name.and_then(|name| Identifier::parse(name).ok()) else {
                return TagMembers::Unavailable;
            };
            match self.0.tag_members(registry, &tag) {
                TagMembership::Unavailable => TagMembers::Unavailable,
                TagMembership::Missing => TagMembers::Missing,
                TagMembership::Members(ids) => ids
                    .iter()
                    .map(|id| key(id.as_str()))
                    .collect::<Option<Vec<_>>>()
                    .map_or(TagMembers::Unavailable, TagMembers::Members),
            }
        })
    }

    fn member<K>(&self, registry: RowRegistry, id: Option<&str>, tag: TagKey<K>) -> Option<bool> {
        let id = Identifier::parse(id?).ok()?;
        let row = self.0.row(registry, &id)?;
        mod_api::__private::with_tag_name(tag.untyped(), |name| {
            let tag = Identifier::parse(name?).ok()?;
            Some(self.0.has_tag(registry, &tag, row))
        })
    }
}
impl Tags for RowTags<'_> {
    fn key(&self, id: &Identifier) -> Option<TagKey> {
        mod_api::__private::tag_key(id)
    }
    fn is_in_tag(&self, item: ItemKey, tag: TagKey<ItemKey>) -> Option<bool> {
        self.member(
            RowRegistry::ITEM,
            mod_api::__private::item_key_id(item),
            tag,
        )
    }
    fn damage_type_in_tag(&self, damage_type: &str, tag: TagKey<DamageTypeKey>) -> Option<bool> {
        self.member(RowRegistry::DAMAGE_TYPE, Some(damage_type), tag)
    }
    fn item_tags(&self, _item: ItemKey) -> Option<Vec<Identifier>> {
        None
    }
    fn item_tag_names(&self) -> Option<Vec<Identifier>> {
        None
    }
    fn block_in_tag(&self, block: BlockKey, tag: TagKey<BlockKey>) -> Option<bool> {
        self.member(
            RowRegistry::BLOCK,
            mod_api::__private::block_key_id(block),
            tag,
        )
    }
    fn fluid_in_tag(&self, _fluid: FluidKey, _tag: TagKey<FluidKey>) -> Option<bool> {
        None
    }
    fn items(&self, tag: TagKey<ItemKey>) -> TagMembers<ItemKey> {
        self.members(RowRegistry::ITEM, tag, mod_api::__private::item_key)
    }
    fn fluids(&self, _tag: TagKey<FluidKey>) -> TagMembers<FluidKey> {
        TagMembers::Unavailable
    }
    fn blocks(&self, tag: TagKey<BlockKey>) -> TagMembers<BlockKey> {
        self.members(RowRegistry::BLOCK, tag, mod_api::__private::block_key)
    }
    fn damage_types(&self, tag: TagKey<DamageTypeKey>) -> TagMembers<Identifier> {
        self.members(RowRegistry::DAMAGE_TYPE, tag, |id| {
            Identifier::parse(id).ok()
        })
    }
}

#[cfg(test)]
mod registered_facts_tests {
    use mod_api::{
        Hooks, Identifier, LootStackEditor, LootTypeContext, ModEntry, ModLootCondition,
        ModLootConditionCodec, ModLootFunction, ModLootFunctionCodec, Registrar,
        RegistrationContext,
    };
    use serde_json::json;
    use std::sync::Arc;
    use sunrise_core::{
        equipment_slot::EquipmentSlot,
        geometry::Vec3,
        nbt::Tag,
        position::BlockPos,
        random::{LegacyRandom, RandomSource},
    };
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    use sunrise_items::{
        items::{ItemStack, Items},
        loot_caps::{ItemCaps, ItemRegistries},
    };
    use sunrise_world::loot::{
        LootExplorationView, LootStackAccess, LootToolAccess,
        access::{
            BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, DamageFacts, EffectFacts,
            EntityFlagFacts, EntityKindFacts, EnvAttr, EnvValue, HolderSetRef, LevelFacts,
            LootBlockDefinition, LootEffects, LootEffectsRead, LootEntityFacts, LootEntityReads,
            LootError, LootFacts, LootLevelReads, LootNbtRead, LootOps, LootParam, LootSlotSource,
            LootStreams, MapId, MapSpec, ParamSet, SlotRange, WeatherFacts,
        },
        bind::{GenerationSources, LootGeneration, LootRegistry, NamedFamily, NamedValues},
        eval::roll_root,
        kinds::RegistryKind,
    };
    use sunrise_world::rows::{BlockRow, DamageTypeRow, EntityTypeRow, RegistryRows, RowRegistry};

    const ENTITIES: [&str; 6] = [
        "test:victim",
        "test:mount",
        "test:hunter",
        "test:arrow",
        "test:player",
        "test:visitor",
    ];
    const DAMAGES: [&str; 1] = ["test:spear"];
    const ITEMS: [&str; 1] = ["minecraft:stick"];

    fn ids(names: &[&str]) -> Vec<Identifier> {
        names
            .iter()
            .map(|name| Identifier::parse(name).unwrap())
            .collect()
    }

    /// The production binding: rows given entry by entry, ids answered back by the same generation.
    fn generation() -> TagGeneration {
        let rows = [
            (RowRegistry::ENTITY_TYPE, &ENTITIES[..]),
            (RowRegistry::DAMAGE_TYPE, &DAMAGES[..]),
            (RowRegistry::ITEM, &ITEMS[..]),
        ]
        .into_iter()
        .flat_map(|(registry, names)| {
            names
                .iter()
                .enumerate()
                .map(move |(row, name)| (registry, *name, row as u32))
        });
        let source = |names: &[&str]| RegistrySource {
            ids: ids(names),
            tags: Vec::new(),
        };
        TagGeneration::bind_with_rows(
            rows,
            &TagSources {
                entity_type: source(&ENTITIES),
                damage_type: source(&DAMAGES),
                item: source(&ITEMS),
                ..TagSources::default()
            },
        )
    }

    struct Sources<'a> {
        rows: &'a TagGeneration,
        rules: Arc<dyn LootRegistry>,
    }
    impl GenerationSources for Sources<'_> {
        fn rows(&self) -> &dyn RegistryRows {
            self.rows
        }
        fn has_entry(&self, _registry: RegistryKind, _id: &Identifier) -> bool {
            false
        }
        fn has_tag(&self, _registry: RegistryKind, _tag: &Identifier) -> bool {
            false
        }
        fn has_row_tag(&self, _registry: RowRegistry, _tag: &Identifier) -> bool {
            false
        }
        fn has_param_set(&self, _id: &Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn LootRegistry> {
            Some(&*self.rules)
        }
    }

    struct TestStack {
        item: String,
        count: i32,
    }
    impl LootToolAccess for TestStack {
        fn item_id(&self) -> &str {
            &self.item
        }
        fn enchantment_at(&self, _index: usize) -> Option<(&str, i32)> {
            None
        }
    }
    impl LootStackAccess for TestStack {
        fn count(&self) -> i32 {
            self.count
        }
        fn damage(&self) -> i32 {
            0
        }
        fn map(&self) -> bool {
            false
        }
        fn components(&self) -> &[(String, Option<Tag>)] {
            &[]
        }
        fn enchantments(&self) -> &[(String, i32)] {
            &[]
        }
        fn potion(&self) -> Option<&str> {
            None
        }
        fn stew_effects(&self) -> &[(String, i32)] {
            &[]
        }
        fn ominous_amplifier(&self) -> Option<i32> {
            None
        }
        fn exploration(&self) -> Option<LootExplorationView<'_>> {
            None
        }
        fn names(&self) -> &[(String, serde_json::Value)] {
            &[]
        }
    }

    fn stack(item: &str, count: i32) -> TestStack {
        TestStack {
            item: item.to_owned(),
            count,
        }
    }

    struct NoBlock(Identifier);
    impl LootBlockDefinition for NoBlock {
        fn id(&self) -> &Identifier {
            &self.0
        }
        fn property(&self, _name: &str) -> Option<BlockPropertyKind<'_>> {
            None
        }
    }

    struct Reads {
        clocks: ClockValues,
        level: Identifier,
        block: NoBlock,
    }
    impl Reads {
        fn new() -> Self {
            let layout = ClockLayout::builtin();
            let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
            Self {
                clocks: ClockValues::new(layout, totals).unwrap(),
                level: Identifier::parse("test:level").unwrap(),
                block: NoBlock(Identifier::parse("minecraft:air").unwrap()),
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
        fn block(&self, _at: BlockPos) -> BlockFacts<'_> {
            BlockFacts {
                block: BlockRow(0),
                properties: &[],
                definition: &self.block,
                entity: None,
            }
        }
        fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
            false
        }
        fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
            EnvValue::Bool(false)
        }
        fn storage(&self, _id: &Identifier) -> Option<&dyn LootNbtRead> {
            None
        }
        fn score(&self, _holder: &str, _objective: &str) -> Option<i32> {
            None
        }
    }

    struct NoEffects;
    impl LootEffects for NoEffects {
        fn nearest_structure(
            &mut self,
            _tag: HolderSetRef,
            _from: BlockPos,
            _radius: i32,
            _skip_known: bool,
        ) -> Option<BlockPos> {
            None
        }
        fn create_map(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
            Err(LootError::Effect("no maps".into()))
        }
    }

    struct Quiet;
    impl LootEffectsRead for Quiet {
        fn effect(&self, _id: &Identifier) -> Option<EffectFacts> {
            None
        }
    }
    impl LootSlotSource for Quiet {
        fn stack(&self, _slot: i32) -> Option<&dyn LootStackAccess> {
            None
        }
    }

    /// One entity's owner-side reads: its type-specific facts, held item and mount.
    struct Beast {
        row: EntityTypeRow,
        flags: EntityFlagFacts,
        kind: EntityKindFacts<'static>,
        mainhand: Option<TestStack>,
        mount: Option<Box<Beast>>,
    }
    impl Beast {
        fn new(row: u32) -> Self {
            Self {
                row: EntityTypeRow(row),
                flags: EntityFlagFacts::default(),
                kind: EntityKindFacts {
                    living: true,
                    ..EntityKindFacts::default()
                },
                mainhand: None,
                mount: None,
            }
        }
        fn facts(&self) -> LootEntityFacts<'_> {
            LootEntityFacts {
                row: self.row,
                uuid: [0; 4],
                pos: Vec3::new(0.0, 0.0, 0.0),
                flags: self.flags,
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
        fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
            &Quiet
        }
        fn team(&self) -> Option<&str> {
            None
        }
        fn score(&self, _objective: &str) -> Option<i32> {
            None
        }
    }

    /// A killed sheep on a mount, hit by a hunter's arrow, with a player and a visitor in the roll.
    struct Scene {
        victim: Beast,
        hunter: Beast,
        arrow: Beast,
        player: Beast,
        visitor: Beast,
    }
    impl Scene {
        fn new() -> Self {
            let mut victim = Beast::new(0);
            victim.flags.on_fire = true;
            victim.kind.sheep = Some(("red", true));
            victim.mainhand = Some(stack("minecraft:stick", 3));
            victim.mount = Some(Box::new(Beast::new(1)));
            Self {
                victim,
                hunter: Beast::new(2),
                arrow: Beast::new(3),
                player: Beast::new(4),
                visitor: Beast::new(5),
            }
        }
        fn facts(&self, damage_row: u32) -> LootFacts<'_> {
            let set = [
                LootParam::ThisEntity,
                LootParam::LastDamagePlayer,
                LootParam::InteractingEntity,
                LootParam::DamageSource,
                LootParam::Origin,
            ]
            .into_iter()
            .fold(ParamSet::default(), ParamSet::with);
            LootFacts {
                set,
                origin: Some(Vec3::new(1.0, 2.0, 3.0)),
                this: Some(self.victim.facts()),
                interacting: Some(self.visitor.facts()),
                attacker: None,
                direct_attacker: None,
                last_damage_player: Some(self.player.facts()),
                damage: Some(DamageFacts {
                    row: DamageTypeRow(damage_row),
                    direct: Some(self.arrow.facts()),
                    causing: Some(self.hunter.facts()),
                    source_pos: None,
                }),
                tool: None,
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                luck: 1.5,
                target: None,
                tool_extra: None,
                enchantment_active: None,
                container: None,
            }
        }
    }

    const PARAMS: [&str; 5] = [
        "minecraft:this_entity",
        "minecraft:damage_source",
        "minecraft:last_damage_player",
        "minecraft:interacting_entity",
        "minecraft:origin",
    ];

    /// The mod's rules: the condition reads every projected operand, the function draws from the roll's stream.
    #[derive(Clone, Copy)]
    struct Rules;
    #[mod_api::__subscriptions]
    impl Hooks for Rules {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.register_loot_function_type(&Identifier::parse("proof:read").unwrap(), Rules);
            r.register_loot_condition_type(&Identifier::parse("proof:spear_hit").unwrap(), Rules);
        }
    }
    impl ModLootFunctionCodec for Rules {
        fn decode(&self, _: &serde_json::Value) -> Result<Arc<dyn ModLootFunction>, String> {
            Ok(Arc::new(Rules))
        }
    }
    impl ModLootConditionCodec for Rules {
        fn decode(&self, _: &serde_json::Value) -> Result<Arc<dyn ModLootCondition>, String> {
            Ok(Arc::new(Rules))
        }
    }
    fn declared() -> Vec<Identifier> {
        PARAMS
            .iter()
            .map(|param| Identifier::parse(param).unwrap())
            .collect()
    }
    impl ModLootCondition for Rules {
        fn referenced_context_params(&self) -> Vec<Identifier> {
            declared()
        }
        fn test(&self, context: &mut dyn LootTypeContext) -> Result<bool, String> {
            let params = context.params();
            let (Some(victim), Some(damage)) = (params.entity(), params.damage()) else {
                return Ok(false);
            };
            let (Some(mount), Some(source), Some(direct), Some(level)) = (
                victim.vehicle(),
                damage.source(),
                damage.direct(),
                params.level(),
            ) else {
                return Ok(false);
            };
            Ok(victim.kind() == "test:victim"
                && victim.living()
                && victim.on_fire()
                && !victim.baby()
                && victim.sheep() == Some(("red", true))
                && victim.equipment_iter().next().map(|(slot, _)| slot) == Some("mainhand")
                && mount.kind() == "test:mount"
                && damage.kind() == "test:spear"
                && source.kind() == "test:hunter"
                && direct.kind() == "test:arrow"
                && params.last_damage_player().map(|player| player.kind()) == Some("test:player")
                && params.interacting_entity().map(|entity| entity.kind()) == Some("test:visitor")
                && params.origin() == Some([1.0, 2.0, 3.0])
                && params.luck() == 1.5
                && (level.dimension(), level.game_time(), level.day_time())
                    == ("test:level", 17, -3)
                && level.raining()
                && !level.thundering())
        }
    }
    impl ModLootFunction for Rules {
        fn referenced_context_params(&self) -> Vec<Identifier> {
            declared()
        }
        fn apply(
            &self,
            stack: &mut LootStackEditor<'_>,
            context: &mut dyn LootTypeContext,
        ) -> Result<(), String> {
            let held = context
                .params()
                .entity()
                .and_then(|victim| victim.equipment("mainhand"))
                .map(|held| held.count())
                .ok_or("the victim holds nothing")?;
            let draw = context.random().next_int_bound(1000);
            stack.set_count(draw + held);
            Ok(())
        }
    }

    fn table() -> serde_json::Value {
        json!({"pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item",
                "name": "minecraft:stick",
                "modifier": [{"type": "proof:read", "condition": {"type": "proof:spear_hit"}}]
            }]
        }]})
    }

    /// Binds the mod rules through `registry()` and rolls the root on a `Given` stream seeded with 5, with the mod installed.
    fn roll(facts: &LootFacts<'_>) -> (Result<Vec<ItemStack>, LootError>, LegacyRandom) {
        let mut out = None;
        mod_platform::testing::with_mods(
            vec![ModEntry::new("proof", Box::new(Rules))].into(),
            || {
                mod_platform::__private::part_tests::install_parts_fixture(
                    mod_api::__private::mods(),
                )
                .unwrap();
                let generation = generation();
                let registries = ItemRegistries::bind(&generation);
                let items = Items::for_tests(Default::default());
                let caps = ItemCaps::new(&items, &registries);
                let id = Identifier::parse("proof:table").unwrap();
                let mut named = NamedValues::default();
                named.insert(NamedFamily::Table, &id, table());
                let loot = LootGeneration::bind(
                    &named,
                    &Sources {
                        rows: &generation,
                        rules: super::registry(),
                    },
                )
                .unwrap();
                let reads = Reads::new();
                let mut effects = NoEffects;
                let mut random = LegacyRandom::new(5);
                let rolled = roll_root(
                    &loot,
                    loot.table_id(&id).unwrap(),
                    LootStreams::Given(&mut random),
                    LootOps {
                        facts,
                        reads: &reads,
                        items: &caps,
                        dynamic: None,
                        effects: &mut effects,
                    },
                )
                .map(|root| root.stacks);
                out = Some((rolled, random));
            },
        );
        out.unwrap()
    }

    /// The total stick count, whatever the real item table splits the roll into.
    fn counted(stacks: Vec<ItemStack>) -> i32 {
        assert!(stacks.iter().all(|stack| &*stack.item == "minecraft:stick"));
        stacks.iter().map(|stack| stack.count as i32).sum()
    }

    #[test]
    fn registered_rules_read_entity_damage_and_level_and_draw_from_the_selected_stream() {
        let scene = Scene::new();
        let (rolled, mut random) = roll(&scene.facts(0));
        let mut reference = LegacyRandom::new(5);
        let draw = RandomSource::next_int_bound(&mut reference, 1000).unwrap();
        assert_eq!(counted(rolled.unwrap()), draw + 3);
        assert_eq!(
            RandomSource::next_long(&mut random),
            RandomSource::next_long(&mut reference)
        );
    }

    #[test]
    fn a_registered_condition_sees_an_absent_entity_as_absent_and_draws_nothing() {
        let scene = Scene::new();
        let mut facts = scene.facts(0);
        facts.this = None;
        let (rolled, mut random) = roll(&facts);
        assert_eq!(counted(rolled.unwrap()), 1);
        assert_eq!(
            RandomSource::next_long(&mut random),
            RandomSource::next_long(&mut LegacyRandom::new(5))
        );
    }

    #[test]
    fn a_damage_row_with_no_id_refuses_the_roll_before_the_rule_runs() {
        let scene = Scene::new();
        let (rolled, mut random) = roll(&scene.facts(99));
        assert!(matches!(
            rolled,
            Err(LootError::Registered(ref message)) if message.contains("has no id")
        ));
        assert_eq!(
            RandomSource::next_long(&mut random),
            RandomSource::next_long(&mut LegacyRandom::new(5))
        );
    }
}
