//! Entity death drops for tools/test_entity_death_loot_parity.py: entity_death_loot_fixture RESOURCES INPUT OUTPUT.
use mod_api::EntityId;
use std::{collections::BTreeMap, fmt::Write as _, fs, num::NonZeroI64, path::Path, sync::Arc};
use sunrise_client::{
    assets::Assets,
    blocks::BlockFacts,
    crafting::Recipes,
    items::{ItemStack, Items},
    mobs::{
        Mob, MobSyncedRef, MobSyncedWork, MobTypes, Species, cube, drops, enderman, gear, raider,
        render::DYE_NAMES, species::can_be_a_baby, sulfur_cube,
    },
};
use sunrise_core::{
    equipment_slot::EquipmentSlot,
    geometry::Vec3,
    identifier::Identifier,
    position::BlockPos,
    random::{LegacyRandom, RandomSource},
};
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_items::{
    LootCandidate,
    loot_caps::{ItemCaps, ItemRegistries, SequencePool},
    random_sequences::RandomSequences,
};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::synced::types::SlotBlockState;
use sunrise_world::{
    loot::{
        LootAbilityTool, LootStackAccess, LootToolAccess,
        access::{
            BlockFacts as LootBlock, BlockPropertyKind, ClockLayout, ClockValues, DamageFacts,
            EffectFacts, EntityFlagFacts, EntityKindFacts, EnvAttr, EnvValue, HolderSetRef,
            LevelFacts, LootBlockDefinition, LootEffectsRead, LootEntityFacts, LootEntityReads,
            LootError, LootFacts, LootItems, LootLevelReads, LootNbtRead, LootOps, LootParam,
            LootSlotSource, LootStreams, ParamSet, SlotRange, WeatherFacts,
        },
        eval,
    },
    native_load_context::{LoopContext, LoopSide},
    proof::k_p1::{ProofEffects, ProofReads},
    registry::{BlockRegistry, BlockStateId},
    rows::{BlockRow, EntityTypeRow, RowRegistry},
};

/// `id[;enchantment:level...]`.
struct Spec {
    item: String,
    enchantments: Vec<(String, u32)>,
}

fn stack(spec: &str) -> Spec {
    let mut parts = spec.split(';');
    let mut s = Spec {
        item: parts.next().unwrap_or("minecraft:air").to_owned(),
        enchantments: Vec::new(),
    };
    for e in parts {
        let (name, level) = e.rsplit_once(':').unwrap_or((e, "1"));
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        s.enchantments.push((name, level.parse().unwrap_or(1)));
    }
    s
}

fn item_stack(spec: &Spec) -> ItemStack {
    let mut stack = ItemStack::new(&spec.item, 1);
    for (id, level) in &spec.enchantments {
        stack.enchant(id, *level);
    }
    stack
}

fn line(s: &ItemStack) -> String {
    let mut out = format!("drop {} {}", s.item, s.count);
    if s.damage != 0 {
        let _ = write!(out, " damage={}", s.damage);
    }
    for (e, l) in s.enchantments() {
        let _ = write!(out, " ench={e}:{l}");
    }
    if let Some(p) = s.potion() {
        let _ = write!(out, " potion={p}");
    }
    if let Some(a) = s.data().and_then(|d| d.ominous_amplifier) {
        let _ = write!(out, " ominous={a}");
    }
    out
}

fn kept(stack: &ItemStack) -> bool {
    stack.count > 0 && &*stack.item != "minecraft:air"
}

fn parse_all(ids: &[&str]) -> sunrise_client::Result<Vec<Identifier>> {
    Ok(ids
        .iter()
        .map(|id| Identifier::parse(id))
        .collect::<Result<Vec<_>, _>>()?)
}

fn registry_source<'a, M: IntoIterator<Item = &'a String>>(
    ids: &[&str],
    tags: impl IntoIterator<Item = (&'a String, M)>,
) -> sunrise_client::Result<RegistrySource> {
    let tags = tags
        .into_iter()
        .map(|(tag, members)| {
            let members: Vec<&str> = members.into_iter().map(String::as_str).collect();
            Ok((Identifier::parse(tag)?, parse_all(&members)?))
        })
        .collect::<sunrise_client::Result<Vec<_>>>()?;
    Ok(RegistrySource {
        ids: parse_all(ids)?,
        tags,
    })
}

fn ordered<'a>(
    registry: RowRegistry,
    ids: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = (RowRegistry, &'a str, u32)> {
    ids.into_iter()
        .enumerate()
        .map(move |(row, id)| (registry, id, row as u32))
}

/// The catalog's own row order, with the tags its loot tables name.
fn bind_tags(items: &Items) -> sunrise_client::Result<TagGeneration> {
    let entities = items.entity_type_tags.registry_source();
    let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
    blocks.sort_unstable();
    let damage: Vec<&str> = items
        .component_registry
        .ids("minecraft:damage_type")
        .iter()
        .map(String::as_str)
        .collect();
    let item_ids: Vec<&str> = items.registry_order.iter().map(|id| &**id).collect();
    let sources = TagSources {
        damage_type: registry_source(&damage, items.damage_type_tag_order.iter())?,
        block: registry_source(&blocks, items.block_tags.iter())?,
        item: registry_source(&item_ids, items.item_tags.iter())?,
        entity_type: RegistrySource {
            ids: entities.ids.clone(),
            tags: entities.tags,
        },
        ..Default::default()
    };
    let rows = ordered(
        RowRegistry::ENTITY_TYPE,
        entities.ids.iter().map(Identifier::as_str),
    )
    .chain(ordered(RowRegistry::DAMAGE_TYPE, damage.iter().copied()))
    .chain(ordered(RowRegistry::BLOCK, blocks.iter().copied()))
    .chain(ordered(RowRegistry::ITEM, item_ids.iter().copied()));
    Ok(TagGeneration::bind_with_rows(rows, &sources))
}

struct Nothing;

impl LootEffectsRead for Nothing {
    fn effect(&self, _: &Identifier) -> Option<EffectFacts> {
        None
    }
}

impl LootSlotSource for Nothing {
    fn stack(&self, _: i32) -> Option<&dyn LootStackAccess> {
        None
    }
}

/// One loot-context entity: the facts and the lazy reads its predicates ask for.
struct Subject {
    kind: String,
    row: EntityTypeRow,
    uuid: [i32; 4],
    pos: Vec3,
    flags: EntityFlagFacts,
    living: bool,
    cube_size: Option<i32>,
    sheep: Option<(String, bool)>,
    captain: Option<bool>,
    frog_variant: Option<String>,
    powered: bool,
    equipment: Vec<(EquipmentSlot, LootCandidate)>,
    vehicle: Option<Box<Subject>>,
}

impl Subject {
    fn new(tags: &TagGeneration, kind: &str, living: bool) -> sunrise_client::Result<Self> {
        let row = tags
            .rows()
            .row(RowRegistry::ENTITY_TYPE, kind)
            .ok_or_else(|| format!("no entity row for {kind}"))?;
        Ok(Self {
            kind: kind.to_owned(),
            row: EntityTypeRow(row),
            uuid: [0; 4],
            pos: Vec3::ZERO,
            flags: EntityFlagFacts::default(),
            living,
            cube_size: None,
            sheep: None,
            captain: None,
            frog_variant: None,
            powered: false,
            equipment: Vec::new(),
            vehicle: None,
        })
    }

    fn facts(&self) -> LootEntityFacts<'_> {
        LootEntityFacts {
            row: self.row,
            uuid: self.uuid,
            pos: self.pos,
            flags: self.flags,
            lazy: self,
        }
    }
}

impl LootEntityReads for Subject {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts {
            living: self.living,
            cube_size: self.cube_size,
            sheep: self
                .sheep
                .as_ref()
                .map(|(color, sheared)| (color.as_str(), *sheared)),
            captain: self.captain,
            frog_variant: self.frog_variant.as_deref(),
            chicken_variant: None,
            powered: self.powered,
        }
    }

    fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        self.equipment
            .iter()
            .find(|(held, _)| *held == slot)
            .map(|(_, stack)| stack as &dyn LootStackAccess)
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        &Nothing
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        self.vehicle.as_deref().map(Subject::facts)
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
        &Nothing
    }

    fn team(&self) -> Option<&str> {
        None
    }

    fn score(&self, _: &str) -> Option<i32> {
        None
    }
}

/// The item caps, tables and level reads every roll of the run shares.
struct Operands<'a> {
    items: &'a Items,
    caps: ItemCaps<'a>,
    reads: SmeltingReads<'a>,
}

/// The proof level's reads with `furnace_smelt`'s `RecipeType.SMELTING` lookup over the vanilla recipes.
struct SmeltingReads<'a> {
    inner: ProofReads,
    recipes: &'a Recipes,
    context: &'a LoopContext,
}

impl LootLevelReads for SmeltingReads<'_> {
    fn level(&self) -> LevelFacts<'_> {
        self.inner.level()
    }
    fn clocks(&self) -> &ClockValues {
        self.inner.clocks()
    }
    fn weather(&self) -> WeatherFacts {
        self.inner.weather()
    }
    fn block(&self, at: BlockPos) -> LootBlock<'_> {
        self.inner.block(at)
    }
    fn biome_in(&self, at: BlockPos, set: HolderSetRef) -> bool {
        self.inner.biome_in(at, set)
    }
    fn env(&self, attr: EnvAttr, at: Vec3) -> EnvValue {
        self.inner.env(attr, at)
    }
    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead> {
        self.inner.storage(id)
    }
    fn score(&self, holder: &str, objective: &str) -> Option<i32> {
        self.inner.score(holder, objective)
    }
    fn smelting_result(
        &self,
        input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError> {
        let stack = ItemStack::new(LootToolAccess::item_id(input), 1);
        let Some(recipe) = self
            .recipes
            .cook(self.context, "minecraft:smelting", &stack)
        else {
            return Ok(None);
        };
        let id = Identifier::parse(&recipe.result.item).map_err(|error| {
            LootError::Effect(format!("furnace_smelt: smelting result id: {error:?}"))
        })?;
        Ok(Some((id, recipe.result.count as i32)))
    }
}

impl Operands<'_> {
    /// A living entity of `kind`, holding `weapon` in its main hand when given.
    fn actor(
        &self,
        tags: &TagGeneration,
        kind: &str,
        weapon: Option<&ItemStack>,
    ) -> sunrise_client::Result<Subject> {
        let mut subject = Subject::new(tags, kind, true)?;
        if let Some(weapon) = weapon {
            subject.equipment.push((
                EquipmentSlot::MainHand,
                self.caps.from_stack(weapon.clone()),
            ));
        }
        Ok(subject)
    }

    /// The mob itself as THIS_ENTITY, with the equipment it holds now.
    fn victim(
        &self,
        tags: &TagGeneration,
        m: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        vehicle: Option<Subject>,
    ) -> sunrise_client::Result<Subject> {
        let species = m.species();
        let mut subject = Subject::new(tags, &m.kind.id, true)?;
        subject.uuid = base.uuid;
        subject.pos = base.position();
        subject.flags = EntityFlagFacts {
            on_fire: m.is_on_fire(base),
            baby: m.is_baby(),
            ..EntityFlagFacts::default()
        };
        subject.vehicle = vehicle.map(Box::new);
        if matches!(
            species,
            Species::Slime | Species::MagmaCube | Species::SulfurCube
        ) {
            subject.cube_size = Some(m.extra.size.max(1));
        }
        if species == Species::Sheep {
            let color = DYE_NAMES[m.extra.color as usize & 15];
            let sheared = synced
                .species()
                .and_then(|s| s.sheared())
                .expect("a sheep has a sheared slot");
            subject.sheep = Some((color.to_owned(), sheared));
        }
        if raider::is_raider(species) {
            subject.captain = Some(raider::is_captain(m));
        }
        subject.powered = species == Species::Creeper && m.extra.charged;
        for (slot, name) in EquipmentSlot::ALL.into_iter().zip(drops::SLOTS) {
            if let Some(held) = drops::slot_item(m, name) {
                subject.equipment.push((slot, self.caps.from_stack(held)));
            }
        }
        Ok(subject)
    }

    fn roll(
        &self,
        table: &str,
        facts: &LootFacts<'_>,
        streams: LootStreams<'_>,
    ) -> sunrise_client::Result<Vec<ItemStack>> {
        let generation = self.items.loot_generation();
        let Some(id) = Identifier::parse(table)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            return Ok(Vec::new());
        };
        let mut effects = ProofEffects::default();
        let rolled = eval::roll_root(
            generation,
            id,
            streams,
            LootOps {
                facts,
                reads: &self.reads,
                items: &self.caps,
                dynamic: None,
                effects: &mut effects,
            },
        )
        .map_err(|error| format!("loot table {table}: {error}"))?;
        Ok(rolled.stacks)
    }
}

/// `LootTable.getRandomItems` of an entity table: a seed's own random, else the table's sequence, else the level's.
fn roll_death(
    ops: &Operands<'_>,
    table: &str,
    facts: &LootFacts<'_>,
    seed: Option<NonZeroI64>,
    level: &mut impl RandomSource,
    sequences: &mut RandomSequences,
    world_seed: i64,
) -> sunrise_client::Result<Vec<drops::Drop>> {
    let mut pool = SequencePool::new(sequences, world_seed);
    let streams = match seed {
        Some(seed) => LootStreams::Seeded(seed),
        None => LootStreams::Level {
            level,
            sequences: &mut pool,
        },
    };
    let mut stacks = ops.roll(table, facts, streams)?;
    stacks.retain(kept);
    Ok(stacks.into_iter().map(drops::Drop::Item).collect())
}

enum PropertyShape {
    Boolean,
    Integer { min: i32, max: i32 },
    Enum(Box<[&'static str]>),
}

/// One registry state's `StateDefinition` and serialized property values.
struct StateDefinition {
    id: Identifier,
    values: Box<[(&'static str, &'static str)]>,
    shapes: Box<[(&'static str, PropertyShape)]>,
}

fn property_shape(values: Vec<&'static str>) -> PropertyShape {
    if values
        .iter()
        .all(|value| matches!(*value, "true" | "false"))
    {
        return PropertyShape::Boolean;
    }
    let numbers: Option<Vec<i32>> = values.iter().map(|value| value.parse().ok()).collect();
    match numbers
        .as_deref()
        .and_then(|n| Some((*n.iter().min()?, *n.iter().max()?)))
    {
        Some((min, max)) => PropertyShape::Integer { min, max },
        None => PropertyShape::Enum(values.into_boxed_slice()),
    }
}

impl StateDefinition {
    fn of(registry: &'static BlockRegistry, state: BlockStateId) -> Option<Self> {
        let row = registry.state(state)?;
        Some(Self {
            id: Identifier::parse(&row.name).ok()?,
            values: row
                .properties
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect(),
            shapes: row
                .properties
                .keys()
                .map(|name| {
                    (
                        name.as_str(),
                        property_shape(registry.property_values(&row.name, name)),
                    )
                })
                .collect(),
        })
    }
}

impl LootBlockDefinition for StateDefinition {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        let (_, shape) = self.shapes.iter().find(|(key, _)| *key == name)?;
        Some(match shape {
            PropertyShape::Boolean => BlockPropertyKind::Boolean,
            PropertyShape::Integer { min, max } => BlockPropertyKind::Integer {
                min: *min,
                max: *max,
            },
            PropertyShape::Enum(values) => BlockPropertyKind::Enum { values },
        })
    }
}

/// `BlockState.getDrops` of the block an enderman carried, rolled with `tool`.
#[allow(clippy::too_many_arguments)]
fn carried_drops(
    ops: &Operands<'_>,
    tags: &TagGeneration,
    registry: &'static BlockRegistry,
    state: BlockStateId,
    tool: Option<&ItemStack>,
    level: &mut impl RandomSource,
    sequences: &mut RandomSequences,
    world_seed: i64,
) -> sunrise_client::Result<Vec<ItemStack>> {
    let Some(table) = ops.items.block_loot_table(registry, state) else {
        return Ok(Vec::new());
    };
    let definition =
        StateDefinition::of(registry, state).ok_or("carried block is not registered")?;
    let block = LootBlock {
        block: tags
            .rows()
            .row(RowRegistry::BLOCK, definition.id.as_str())
            .map_or(BlockRow(u32::MAX), BlockRow),
        properties: &definition.values,
        definition: &definition,
        entity: None,
    };
    let facts = LootFacts {
        set: ParamSet::default()
            .with(LootParam::Origin)
            .with(LootParam::BlockState)
            .with(LootParam::Tool),
        origin: Some(Vec3::new(0.5, 64.5, 0.5)),
        this: None,
        interacting: None,
        target: None,
        attacker: None,
        direct_attacker: None,
        last_damage_player: None,
        damage: None,
        tool: tool.map(|tool| tool as &dyn LootToolAccess),
        tool_extra: tool.map(|tool| tool as &dyn LootAbilityTool),
        explosion_radius: None,
        block: Some(block),
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: 0.0,
    };
    let mut pool = SequencePool::new(sequences, world_seed);
    ops.roll(
        &table,
        &facts,
        LootStreams::Level {
            level,
            sequences: &mut pool,
        },
    )
}

/// What a death asks about equipment: the victim's, and the killer's weapon for the equipment-drop enchantments.
struct Equipment<'a> {
    items: &'a Items,
    victim: &'a str,
    damage_type: &'a str,
    attacker: Option<&'a Subject>,
    direct: Option<&'a Subject>,
    weapon: Option<&'a ItemStack>,
    is_direct: bool,
}

impl drops::DeathEquipment for Equipment<'_> {
    fn prevents_drop(&self, stack: &ItemStack) -> bool {
        self.items
            .enchantments
            .has_component(stack, "minecraft:prevent_equipment_drop")
    }

    fn max_damage(&self, stack: &ItemStack) -> i32 {
        sunrise_sim::stations::max_damage(self.items, stack)
    }

    fn enchanted_chance(&mut self, chance: f32, victim_random: &mut LegacyRandom) -> f32 {
        let Some(weapon) = self.weapon else {
            return chance;
        };
        let enchantments = &self.items.enchantments;
        let mut levels = weapon.all_enchantments().into_owned();
        levels.retain(|(id, _)| {
            enchantments.get(id).is_some_and(|enchantment| {
                enchantment
                    .effects
                    .get("minecraft:equipment_drops")
                    .is_some()
                    && enchantment.matches_slot("mainhand")
            })
        });
        let ctx = sunrise_items::enchant::EffectContext {
            items: Some(self.items),
            damage_type: Some(self.damage_type),
            is_direct: self.is_direct,
            this: Some(self.victim),
            attacker: self.attacker.map(|a| a.kind.as_str()),
            direct_attacker: self.direct.map(|d| d.kind.as_str()),
            ..Default::default()
        };
        enchantments.modify_entity_value(
            &levels,
            "minecraft:equipment_drops",
            &ctx,
            &mut LegacyRandom::new(0),
            victim_random,
            chance,
        )
    }

    fn choose(&mut self, choice: drops::EquipmentChoice<'_>) -> f32 {
        choice.chance
    }
}

pub fn main() -> sunrise_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(
        args.get(1)
            .ok_or("usage: entity_death_loot_fixture RESOURCES INPUT OUTPUT")?,
    );
    let input = fs::read_to_string(args.get(2).ok_or("missing INPUT")?)?;
    let types = MobTypes::load(root)?;
    let defaults = sunrise_world::item_defaults::read(root)?;
    // Block loot for an enderman's carried block (BlockState.getDrops).
    let assets = Assets::load(root)?;
    let registry = assets.registry;
    let facts = BlockFacts::load(root, registry)?;
    let mut block_items = Items::load(
        root,
        registry,
        &facts,
        &sunrise_world::loot::PackOverlay::NONE,
        &defaults,
    )?;
    // The world's frozen damage registry, as world entry binds it after Items::load.
    let damage =
        sunrise_world::damage_source::Catalog::load(root, &sunrise_world::loot::PackOverlay::NONE)?;
    Arc::make_mut(&mut block_items.enchantments).bind_damage_catalog(&damage);
    block_items.bind_component_damage_catalog(&damage);
    let tags = bind_tags(&block_items)?;
    let registries = ItemRegistries::bind(&tags);
    let layout = ClockLayout::builtin();
    let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
    let clocks = ClockValues::new(layout, totals).map_err(|error| format!("{error:?}"))?;
    let recipes = Recipes::load(
        root,
        &block_items,
        &sunrise_world::loot::PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )?;
    let loop_context = crate::test_resources::loop_context(LoopSide::Server);
    let ops = Operands {
        items: &block_items,
        caps: ItemCaps::new(&block_items, &registries),
        reads: SmeltingReads {
            inner: ProofReads::new(clocks),
            recipes: &recipes,
            context: &loop_context,
        },
    };
    // The stand-in level's random (RandomSource.create(0)), never reset.
    let mut level_random = LegacyRandom::new(0);
    let mut out = String::new();
    for raw in input.lines() {
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        let mut c = BTreeMap::new();
        let mut name = "";
        for token in raw.split_whitespace() {
            match token.split_once('=') {
                Some((k, v)) => {
                    c.insert(k, v);
                }
                None => name = token,
            }
        }
        let get =
            |k: &str, d: &'static str| -> String { c.get(k).copied().unwrap_or(d).to_owned() };
        let _ = writeln!(out, "== {name}");
        let Some(kind) = types.types.get(c["type"]) else {
            let _ = writeln!(out, "error unsupported {}", c["type"]);
            continue;
        };
        let kind = Arc::new(kind.clone());
        let world_seed: i64 = get("seed", "0").parse()?;
        let kills: i64 = get("kills", "1").parse()?;
        let rand: i64 = get("rand", "0").parse()?;
        let mut sequences = RandomSequences::default();
        for k in 0..kills {
            let _ = writeln!(out, "kill {k}");
            let mut m = Mob::new(kind.clone(), 0.0);
            let mut base = EntityBase::new(
                EntityId::new(1).expect("a fixture mob's id is not zero"),
                m.kind.type_key,
                [0; 4],
                Vec3::new(0.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            // EntityType.create(LOAD) gives no equipment.
            for slot in drops::SLOTS {
                drops::clear_slot(&mut m, slot);
            }
            if get("baby", "0") == "1" && can_be_a_baby(m.species()) {
                m.extra.age = -24000;
            }
            if get("fire", "0") == "1" {
                base.fire_ticks = 100;
            }
            // A cube made with EntityType.create(LOAD) was never sized.
            if matches!(m.species(), Species::Slime | Species::MagmaCube) {
                m.extra.size = 0;
            }
            let mut synced = MobSyncedWork::for_mob(&m, None);
            if let Some(size) = c.get("size") {
                let size: i32 = size.parse()?;
                if m.species() == Species::SulfurCube {
                    sulfur_cube::set_size(&mut m, &mut synced, size, true);
                } else {
                    cube::set_size(&mut m, &mut synced, size);
                }
            }
            if let Some(color) = c.get("color") {
                m.extra.color = DYE_NAMES.iter().position(|d| d == color).unwrap_or(0) as u8;
            }
            synced
                .species_mut()
                .map(|s| s.set_sheared(get("sheared", "0") == "1"));
            if let Some(block) = c.get("carried") {
                let state = registry
                    .default_state(block)
                    .ok_or_else(|| format!("unknown block {block}"))?;
                synced
                    .species_mut()
                    .map(|s| s.set_carried(Some(SlotBlockState(state.0 as i32))));
            }
            if get("leader", "0") == "1" {
                raider::state_mut(&mut m).patrol_leader = true;
            }
            if get("captain", "0") == "1" {
                m.extra.set_slot_id(
                    sunrise_items::equipment::HEAD,
                    Some(Arc::from(raider::BANNER)),
                );
            }
            let mut chances = [drops::DEFAULT_DROP_CHANCE; 8];
            for (i, slot) in drops::SLOTS.iter().enumerate() {
                if let Some(spec) = c.get(slot) {
                    let s = stack(spec);
                    let item: Option<Arc<str>> = Some(Arc::from(s.item.as_str()));
                    let index = match *slot {
                        "mainhand" => {
                            m.extra.set_main_hand(item);
                            Some(gear::MAIN)
                        }
                        "offhand" => {
                            m.extra.set_slot_id(sunrise_items::equipment::OFFHAND, item);
                            Some(gear::OFF)
                        }
                        "head" => {
                            m.extra.set_slot_id(sunrise_items::equipment::HEAD, item);
                            Some(gear::HEAD)
                        }
                        "body" => {
                            m.extra.set_body(item);
                            None
                        }
                        "saddle" => {
                            m.set_saddle(Some(ItemStack::new(&s.item, 1)));
                            None
                        }
                        "chest" => {
                            m.extra.set_slot_id(sunrise_items::equipment::CHEST, item);
                            Some(gear::CHEST)
                        }
                        "legs" => {
                            m.extra.set_slot_id(sunrise_items::equipment::LEGS, item);
                            Some(gear::LEGS)
                        }
                        "feet" => {
                            m.extra.set_slot_id(sunrise_items::equipment::FEET, item);
                            Some(gear::FEET)
                        }
                        _ => None,
                    };
                    if let Some(index) = index
                        && !s.enchantments.is_empty()
                    {
                        let levels = s
                            .enchantments
                            .iter()
                            .map(|(e, l)| (Arc::from(e.as_str()), *l))
                            .collect();
                        gear::set(&mut m, index, levels);
                    }
                }
                if let Some(chance) = c.get(format!("chance_{slot}").as_str()) {
                    chances[i] = chance.parse()?;
                }
            }
            m.extra.drop_chances = Some(Box::new(chances));
            m.random.set_seed(rand + k);
            // The killer, the last player to hurt the victim and the damage source.
            let killer_id = get("killer", "none");
            let weapon = c.get("weapon").map(|w| item_stack(&stack(w)));
            let pkill = get("pkill", if killer_id == "player" { "1" } else { "0" }) == "1";
            let player = if pkill {
                let held = weapon.as_ref().filter(|_| killer_id == "player");
                Some(ops.actor(&tags, "minecraft:player", held)?)
            } else {
                None
            };
            let has_killer = killer_id != "none";
            let spawn_killer = || -> sunrise_client::Result<Option<Subject>> {
                if !has_killer {
                    return Ok(None);
                }
                let id = if killer_id == "player" {
                    "minecraft:player"
                } else {
                    killer_id.as_str()
                };
                let mut e = ops.actor(&tags, id, weapon.as_ref())?;
                if killer_id != "player" {
                    e.frog_variant = c.get("frog").map(|f| f.to_string());
                    e.powered = get("charged", "0") == "1";
                }
                Ok(Some(e))
            };
            let projectile = |kind: &str| -> sunrise_client::Result<Option<Subject>> {
                Ok(Some(Subject::new(&tags, kind, false)?))
            };
            let melee = if killer_id == "player" {
                "minecraft:player_attack"
            } else {
                "minecraft:mob_attack"
            };
            let (damage_kind, source, direct) = match get("source", "attack").as_str() {
                "attack" if has_killer => (melee, spawn_killer()?, spawn_killer()?),
                "arrow" => (
                    "minecraft:arrow",
                    spawn_killer()?,
                    projectile("minecraft:arrow")?,
                ),
                "fireball" if has_killer => (
                    "minecraft:fireball",
                    spawn_killer()?,
                    projectile("minecraft:fireball")?,
                ),
                "fireball" => (
                    "minecraft:unattributed_fireball",
                    projectile("minecraft:fireball")?,
                    projectile("minecraft:fireball")?,
                ),
                "explosion" if has_killer => (
                    "minecraft:player_explosion",
                    spawn_killer()?,
                    spawn_killer()?,
                ),
                "explosion" => ("minecraft:explosion", None, None),
                "lightning" => ("minecraft:lightning_bolt", None, None),
                "fire" => ("minecraft:on_fire", None, None),
                _ => ("minecraft:generic", None, None),
            };
            let is_direct = match (&source, &direct) {
                (None, None) => true,
                (Some(a), Some(b)) => a.kind == b.kind,
                _ => false,
            };
            let vehicle = c
                .get("vehicle")
                .map(|v| ops.actor(&tags, v, None))
                .transpose()?;
            let luck: f32 = get("luck", "0").parse()?;
            let origin = Vec3::new(0.5, 64.0, 0.5);
            let damage_row = tags
                .damage_row_of(damage_kind)
                .ok_or_else(|| format!("no damage row for {damage_kind}"))?;
            // The victim's facts are read before the prelude takes anything off it.
            let this = ops.victim(&tags, &m, &base, synced.read(), vehicle)?;
            let (this_facts, source_facts, direct_facts) = (
                this.facts(),
                source.as_ref().map(Subject::facts),
                direct.as_ref().map(Subject::facts),
            );
            let player_facts = player.as_ref().map(Subject::facts);
            let death_facts = |credited: bool| LootFacts {
                set: [
                    (true, LootParam::Origin),
                    (true, LootParam::ThisEntity),
                    (credited && player.is_some(), LootParam::LastDamagePlayer),
                    (true, LootParam::DamageSource),
                    (source.is_some(), LootParam::AttackingEntity),
                    (direct.is_some(), LootParam::DirectAttackingEntity),
                ]
                .into_iter()
                .filter(|(present, _)| *present)
                .fold(ParamSet::default(), |set, (_, param)| set.with(param)),
                origin: Some(origin),
                this: Some(this_facts),
                interacting: None,
                target: None,
                attacker: source_facts,
                direct_attacker: direct_facts,
                last_damage_player: player_facts.filter(|_| credited),
                damage: Some(DamageFacts {
                    row: damage_row,
                    direct: direct_facts,
                    causing: source_facts,
                    source_pos: None,
                }),
                tool: None,
                tool_extra: None,
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                enchantment_active: None,
                container: None,
                luck: if credited && player.is_some() {
                    luck
                } else {
                    0.0
                },
            };
            // Vanilla's entity tables all name a random sequence: no level random.
            let mut level = LegacyRandom::new(0);
            let mut prelude = drops::death_prelude(&mut m);
            let mut dropped = Vec::new();
            // Creeper.killedEntity: a charged creeper's victim drops its head.
            if source
                .as_ref()
                .is_some_and(|s| s.kind == "minecraft:creeper" && s.powered)
            {
                dropped.extend(roll_death(
                    &ops,
                    "minecraft:charged_creeper/root",
                    &death_facts(false),
                    None,
                    &mut level,
                    &mut sequences,
                    world_seed,
                )?);
            }
            dropped.append(&mut prelude.drops);
            let table = drops::death_loot_table(&m, true);
            if let Some(table) = table.as_deref() {
                dropped.extend(roll_death(
                    &ops,
                    table,
                    &death_facts(pkill),
                    NonZeroI64::new(m.extra.death_table_seed),
                    &mut level,
                    &mut sequences,
                    world_seed,
                )?);
            }
            let mut equipment = Equipment {
                items: &block_items,
                victim: &kind.id,
                damage_type: damage_kind,
                attacker: source.as_ref(),
                direct: direct.as_ref(),
                weapon: source.as_ref().and(weapon.as_ref()),
                is_direct,
            };
            let mut items = drops::finish_death(
                &mut m,
                &mut synced,
                prelude,
                dropped,
                table.is_some(),
                pkill,
                source.as_ref().is_some_and(|s| s.living),
                &mut equipment,
            );
            if let Some(reward) = drops::experience_reward(&mut m, pkill, true) {
                items.push(drops::Drop::Experience(reward));
            }
            for d in items {
                let _ = match d {
                    drops::Drop::Item(s) | drops::Drop::Aged(s, _) => writeln!(out, "{}", line(&s)),
                    drops::Drop::CarriedBlock(state) => {
                        let tool = enderman::carried_block_tool(
                            &block_items.enchantments,
                            &block_items,
                            &mut m.random,
                            0.0,
                        );
                        let stacks = carried_drops(
                            &ops,
                            &tags,
                            registry,
                            state,
                            enderman::carried_block_roll(&tool).held,
                            &mut level_random,
                            &mut sequences,
                            world_seed,
                        )?;
                        for s in stacks
                            .iter()
                            .filter(|s| enderman::carried_block_drop_kept(s))
                        {
                            let _ = write!(out, "drop {} {}", s.item, s.count);
                            if s.damage != 0 {
                                let _ = write!(out, " damage={}", s.damage);
                            }
                            let _ = writeln!(out);
                        }
                        Ok(())
                    }
                    drops::Drop::Experience(amount) => {
                        let mut left = amount.max(0) as u32;
                        while left > 0 {
                            let v = sunrise_world::level::removal::orb_value(left);
                            left -= v;
                            let _ = writeln!(out, "orb {v}");
                        }
                        Ok(())
                    }
                };
            }
        }
    }
    fs::write(args.get(3).ok_or("missing OUTPUT")?, out)?;
    Ok(())
}
