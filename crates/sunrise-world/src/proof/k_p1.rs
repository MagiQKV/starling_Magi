//! PR-1: layering and the disjoint borrow split of the K-P1 loot contract, over proof-local capabilities.
use crate::loot::access::{
    BlockFacts, ClockLayout, ClockValues, ClockValuesMismatch, EnvAttr, EnvValue, HolderSetRef,
    LootCx, LootDynamic, LootEffects, LootError, LootFacts, LootItems, LootLevelReads, LootNbtRead,
    LootOps, LootRegistries, LootRootModifier, LootSequences, LootStreams, MapId, MapSpec,
    ParamSet, RootModifierError, RootModifierRefusal, WeatherFacts, apply_root_modifiers,
};
use crate::loot::roll_random::RollRandom;
use crate::loot::{
    ApiExplorationMap, LootExplorationView, LootStackAccess, LootStackEditAccess, LootToolAccess,
};
use crate::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use sunrise_core::{
    geometry::Vec3, identifier::Identifier, nbt::Tag, position::BlockPos, random::LegacyRandom,
};

pub struct ProofStack {
    pub item: ItemRow,
    pub count: i32,
}

pub struct ProofCandidate {
    pub row: ItemRow,
    pub stack: ProofLootStack,
}

#[derive(Clone)]
pub struct ProofLootStack {
    item: String,
    count: i32,
    damage: i32,
    map: bool,
    enchantments: Vec<(String, i32)>,
    potion: Option<String>,
    stew_effects: Vec<(String, i32)>,
    ominous_amplifier: Option<i32>,
    exploration: Option<ApiExplorationMap>,
    names: Vec<(String, Value)>,
    components: Vec<(String, Option<Tag>)>,
}

impl LootToolAccess for ProofLootStack {
    fn item_id(&self) -> &str {
        &self.item
    }
    fn enchantment_at(&self, index: usize) -> Option<(&str, i32)> {
        self.enchantments
            .get(index)
            .map(|(id, level)| (id.as_str(), *level))
    }
}

impl LootStackAccess for ProofLootStack {
    fn count(&self) -> i32 {
        self.count
    }
    fn damage(&self) -> i32 {
        self.damage
    }
    fn map(&self) -> bool {
        self.map
    }
    fn components(&self) -> &[(String, Option<Tag>)] {
        &self.components
    }
    fn enchantments(&self) -> &[(String, i32)] {
        &self.enchantments
    }
    fn potion(&self) -> Option<&str> {
        self.potion.as_deref()
    }
    fn stew_effects(&self) -> &[(String, i32)] {
        &self.stew_effects
    }
    fn ominous_amplifier(&self) -> Option<i32> {
        self.ominous_amplifier
    }
    fn exploration(&self) -> Option<LootExplorationView<'_>> {
        let map = self.exploration.as_ref()?;
        Some(LootExplorationView::new(
            &map.destination,
            &map.decoration,
            map.zoom,
            map.search_radius,
            map.skip_existing_chunks,
        ))
    }
    fn names(&self) -> &[(String, Value)] {
        &self.names
    }
}

impl LootStackEditAccess for ProofLootStack {
    fn as_view(&self) -> &dyn LootStackAccess {
        self
    }
    fn set_item_id(&mut self, id: &str) {
        self.item = id.to_owned();
    }
    fn set_count(&mut self, count: i32) {
        self.count = count;
    }
    fn set_damage(&mut self, damage: i32) {
        self.damage = damage;
    }
    fn set_map(&mut self, map: bool) {
        self.map = map;
    }
    fn set_ominous_amplifier(&mut self, amplifier: Option<i32>) {
        self.ominous_amplifier = amplifier;
    }
    fn set_potion_id(&mut self, potion: Option<String>) {
        self.potion = potion;
    }
    fn set_exploration(&mut self, exploration: Option<ApiExplorationMap>) {
        self.exploration = exploration;
    }
    fn push_enchantment(&mut self, id: String, level: i32) {
        self.enchantments.push((id, level));
    }
    fn set_enchantment(&mut self, id: String, level: i32) {
        match self.enchantments.iter_mut().find(|(name, _)| *name == id) {
            Some(entry) => entry.1 = level,
            None => self.enchantments.push((id, level)),
        }
    }
    fn set_enchantments(&mut self, enchantments: Vec<(String, i32)>) {
        self.enchantments = enchantments;
    }
    fn clear_enchantments(&mut self) {
        self.enchantments.clear();
    }
    fn push_stew_effect(&mut self, id: String, duration_ticks: i32) {
        self.stew_effects.push((id, duration_ticks));
    }
    fn set_stew_effects(&mut self, effects: Vec<(String, i32)>) {
        self.stew_effects = effects;
    }
    fn clear_stew_effects(&mut self) {
        self.stew_effects.clear();
    }
    fn push_name_value(&mut self, id: String, value: Value) {
        self.names.push((id, value));
    }
    fn set_name_value(&mut self, id: String, value: Value) {
        self.names.retain(|(existing, _)| *existing != id);
        self.names.push((id, value));
    }
    fn set_names_values(&mut self, names: Vec<(String, Value)>) {
        self.names = names;
    }
    fn clear_names(&mut self) {
        self.names.clear();
    }
    fn push_component(&mut self, id: String, value: Option<Tag>) {
        self.components.push((id, value));
    }
    fn set_components(&mut self, components: Vec<(String, Option<Tag>)>) {
        self.components = components;
    }
    fn clear_components(&mut self) {
        self.components.clear();
    }
    fn retain_components(&mut self, keep: &mut dyn FnMut(&str, Option<&Tag>) -> bool) {
        self.components
            .retain(|(id, value)| keep(id.as_str(), value.as_ref()));
    }
}

pub struct ProofRegistries;
impl RegistryRows for ProofRegistries {
    fn row(&self, _registry: RowRegistry, _id: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
        false
    }
}
impl LootRegistries for ProofRegistries {
    fn item_id(&self, _row: ItemRow) -> Option<&Identifier> {
        None
    }
    fn id_of(&self, _registry: RowRegistry, _row: u32) -> Option<&Identifier> {
        None
    }
}

pub struct ProofItems {
    pub modifiers: Vec<Arc<dyn LootRootModifier<ProofItems>>>,
}

fn proof_layout() -> &'static Arc<ClockLayout> {
    static LAYOUT: OnceLock<Arc<ClockLayout>> = OnceLock::new();
    LAYOUT.get_or_init(|| {
        ClockLayout::new(["proof:game", "proof:day", "proof:bonus"].map(Box::<str>::from))
    })
}

fn proof_clocks(day_time: i64) -> Result<ClockValues, ClockValuesMismatch> {
    let layout = proof_layout();
    let totals = layout
        .ids()
        .map(|id| match layout.name(id) {
            "proof:day" => day_time,
            "proof:bonus" => 5,
            _ => 0,
        })
        .collect::<Arc<[i64]>>();
    ClockValues::new(layout.clone(), totals)
}

/// Reads one proof clock by id and by name; the two lookups must agree.
fn clock_total(reads: &dyn LootLevelReads, path: &str) -> Result<i64, LootError> {
    let name = format!("proof:{path}");
    let missing = || LootError::Registered(format!("missing clock {name}"));
    let id = proof_layout().resolve(&name).ok_or_else(missing)?;
    let by_id = reads.clocks().total(id).ok_or_else(missing)?;
    let by_name = reads.clocks().total_by_name(&name).ok_or_else(missing)?;
    if by_id != by_name {
        return Err(LootError::Registered(format!(
            "clock {name} totals differ by id and by name"
        )));
    }
    Ok(by_id)
}

/// The published list plus every modifier refusal recorded while building it.
pub struct RootOutput<S> {
    pub stacks: Vec<S>,
    pub refusals: Vec<RootModifierRefusal>,
}

/// Bumps every candidate's count, then appends one candidate sized by a named clock plus a draw on the active stream.
pub struct ClockedRootModifier;
impl<I: LootItems> LootRootModifier<I> for ClockedRootModifier {
    fn apply(
        &self,
        list: &mut Vec<I::Candidate>,
        cx: &mut LootCx<'_, '_, I>,
    ) -> Result<(), RootModifierError> {
        let LootCx { ops, stream } = cx;
        let items = ops.items;
        let bonus = i32::try_from(clock_total(ops.reads, "bonus")?).unwrap_or(0);
        for candidate in list.iter_mut() {
            let edit = items.edit(candidate);
            let count = edit.count();
            edit.set_count(count + 1);
        }
        let draw = stream.next_int_bound(4)?;
        list.push(items.candidate(ItemRow(7), bonus + draw));
        Ok(())
    }
}

/// Appends a candidate sized by one draw on the active stream, then refuses.
pub struct RefusingRootModifier;
impl<I: LootItems> LootRootModifier<I> for RefusingRootModifier {
    fn apply(
        &self,
        list: &mut Vec<I::Candidate>,
        cx: &mut LootCx<'_, '_, I>,
    ) -> Result<(), RootModifierError> {
        let LootCx { ops, stream } = cx;
        let draw = stream.next_int_bound(4)?;
        list.push(ops.items.candidate(ItemRow(6), draw + 1));
        Err(RootModifierError::Refused(format!(
            "refused after drawing {draw}"
        )))
    }
}

/// Fails the evaluator outright.
pub struct FatalRootModifier;
impl<I: LootItems> LootRootModifier<I> for FatalRootModifier {
    fn apply(
        &self,
        _list: &mut Vec<I::Candidate>,
        _cx: &mut LootCx<'_, '_, I>,
    ) -> Result<(), RootModifierError> {
        Err(RootModifierError::Fatal(LootError::Effect("fatal".into())))
    }
}

fn proof_stack(row: ItemRow, count: i32) -> ProofLootStack {
    ProofLootStack {
        item: format!("proof:{}", row.0),
        count,
        damage: 0,
        enchantments: Vec::new(),
        potion: None,
        map: false,
        exploration: None,
        ominous_amplifier: None,
        stew_effects: Vec::new(),
        names: Vec::new(),
        components: Vec::new(),
    }
}

impl LootItems for ProofItems {
    type Stack = ProofStack;
    type Candidate = ProofCandidate;
    fn registries(&self) -> &dyn LootRegistries {
        &ProofRegistries
    }
    fn candidate(&self, item: ItemRow, count: i32) -> ProofCandidate {
        ProofCandidate {
            row: item,
            stack: proof_stack(item, count),
        }
    }
    fn from_stack(&self, stack: ProofStack) -> ProofCandidate {
        self.candidate(stack.item, stack.count)
    }
    fn edit<'c>(&self, c: &'c mut ProofCandidate) -> &'c mut dyn LootStackEditAccess {
        &mut c.stack
    }
    fn max_stack(&self, _c: &ProofCandidate) -> i32 {
        16
    }
    fn split(&self, mut c: ProofCandidate, at: i32) -> (ProofCandidate, ProofCandidate) {
        let mut tail = ProofCandidate {
            row: c.row,
            stack: c.stack.clone(),
        };
        tail.stack.count -= at;
        c.stack.count = at;
        (c, tail)
    }
    fn into_stack(&self, c: ProofCandidate) -> ProofStack {
        ProofStack {
            item: c.row,
            count: c.stack.count,
        }
    }
    fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<ProofItems>>] {
        &self.modifiers
    }
}

struct ProofBlockDef(Identifier);
impl crate::loot::access::LootBlockDefinition for ProofBlockDef {
    fn id(&self) -> &Identifier {
        &self.0
    }
    fn property(&self, _name: &str) -> Option<crate::loot::access::BlockPropertyKind<'_>> {
        None
    }
}

pub struct ProofReads {
    pub clocks: ClockValues,
    level_id: Identifier,
    block_def: ProofBlockDef,
}
impl ProofReads {
    pub fn new(clocks: ClockValues) -> Self {
        Self {
            clocks,
            level_id: Identifier::parse("minecraft:overworld").expect("valid overworld id"),
            block_def: ProofBlockDef(Identifier::parse("minecraft:stone").expect("valid stone id")),
        }
    }
}
impl LootLevelReads for ProofReads {
    fn level(&self) -> crate::loot::access::LevelFacts<'_> {
        crate::loot::access::LevelFacts {
            id: &self.level_id,
            game_time: 0,
            day_time: 0,
        }
    }
    fn clocks(&self) -> &ClockValues {
        &self.clocks
    }
    fn weather(&self) -> WeatherFacts {
        WeatherFacts::default()
    }
    fn block(&self, _at: BlockPos) -> BlockFacts<'_> {
        BlockFacts {
            block: BlockRow(1),
            properties: &[],
            definition: &self.block_def,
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

pub struct ProofSequences {
    pub named: LegacyRandom,
    pub other: LegacyRandom,
}
impl LootSequences for ProofSequences {
    fn sequence(&mut self, id: &Identifier) -> &mut dyn RollRandom {
        if id.path() == "named" {
            &mut self.named
        } else {
            &mut self.other
        }
    }
}

#[derive(Default)]
pub struct ProofEffects {
    pub searches: u32,
}
impl LootEffects for ProofEffects {
    fn nearest_structure(
        &mut self,
        _tag: HolderSetRef,
        from: BlockPos,
        _radius: i32,
        _skip_known: bool,
    ) -> Option<BlockPos> {
        self.searches += 1;
        Some(from)
    }
    fn create_map(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
        Ok(MapId(0))
    }
}

pub struct ProofDynamic;
impl LootDynamic<ProofCandidate> for ProofDynamic {
    fn drops(&mut self, _name: &Identifier, out: &mut dyn FnMut(ProofCandidate)) {
        out(ProofCandidate {
            row: ItemRow(9),
            stack: proof_stack(ItemRow(9), 40),
        });
    }
}

/// One raw roll on `cx.stream`; depth 0 then nests a second raw roll on the same stream.
fn raw_roll<I: LootItems>(
    cx: &mut LootCx<'_, '_, I>,
    id: &Identifier,
    depth: u8,
    out: &mut dyn FnMut(I::Candidate),
) -> Result<(), LootError> {
    let LootCx { ops, stream } = cx;
    let reads = ops.reads;
    let items = ops.items;
    let day_time = clock_total(reads, "day")?;
    let total = i32::try_from(day_time % 7).map_or(0, |t| t + 1);
    let draw = stream.next_int_bound(total)?;
    let at = BlockPos::new(draw, 0, 0);
    let block = reads.block(at);
    let _stored = reads.storage(id);
    let near = ops.effects.nearest_structure(HolderSetRef(0), at, 16, true);
    let mut candidate = items.candidate(ItemRow(block.block.0), 1);
    let bonus = i32::from(near.is_some() && clock_total(reads, "game")? == 0);
    items.edit(&mut candidate).set_count(draw + 1 + bonus);
    out(candidate);
    if let Some(dynamic) = ops.dynamic.as_deref_mut() {
        dynamic.drops(id, out);
    }
    if depth == 0 {
        raw_roll(cx, id, 1, out)?;
    }
    Ok(())
}

/// Root entry: stream selection, a raw roll on it, `max_stack` splitting, then the list-level root modifiers on the same stream.
pub fn sequenced_root<I: LootItems>(
    table_sequence: Option<&Identifier>,
    id: &Identifier,
    streams: LootStreams<'_>,
    ops: LootOps<'_, I>,
) -> Result<RootOutput<I::Stack>, LootError> {
    let mut seeded;
    let stream: &mut dyn RollRandom = match streams {
        LootStreams::Seeded(seed) => {
            seeded = LegacyRandom::new(seed.get());
            &mut seeded
        }
        LootStreams::Given(random) => random,
        LootStreams::Level { level, sequences } => match table_sequence {
            Some(sequence) => sequences.sequence(sequence),
            None => level,
        },
    };
    let mut cx = LootCx { ops, stream };
    let mut rolled = Vec::new();
    raw_roll(&mut cx, id, 0, &mut |c| rolled.push(c))?;
    let items = cx.ops.items;
    let mut generated = Vec::new();
    for mut rest in rolled {
        let max = items.max_stack(&rest);
        loop {
            let count = items.edit(&mut rest).count();
            if max <= 0 || count <= max {
                generated.push(rest);
                break;
            }
            let (head, tail) = items.split(rest, max);
            generated.push(head);
            rest = tail;
        }
    }
    let refusals = apply_root_modifiers(&mut generated, &mut cx)?;
    Ok(RootOutput {
        stacks: generated.into_iter().map(|c| items.into_stack(c)).collect(),
        refusals,
    })
}

/// Runs `sequenced_root` over the proof-local capabilities on the level stream.
pub fn run_level(
    day_time: i64,
    sequence: Option<&Identifier>,
) -> Result<RootOutput<ProofStack>, LootError> {
    let mut level = LegacyRandom::new(1);
    let mut sequences = ProofSequences {
        named: LegacyRandom::new(2),
        other: LegacyRandom::new(3),
    };
    run_on(
        day_time,
        sequence,
        Vec::new(),
        LootStreams::Level {
            level: &mut level,
            sequences: &mut sequences,
        },
    )
}

/// Runs `sequenced_root` with the given root modifiers on the given stream selection.
pub fn run_on(
    day_time: i64,
    sequence: Option<&Identifier>,
    modifiers: Vec<Arc<dyn LootRootModifier<ProofItems>>>,
    streams: LootStreams<'_>,
) -> Result<RootOutput<ProofStack>, LootError> {
    let id = Identifier::parse("proof:table").map_err(|e| LootError::Registered(e.to_string()))?;
    let items = ProofItems { modifiers };
    let clocks = proof_clocks(day_time)
        .map_err(|e| LootError::Registered(format!("clock layout mismatch: {e:?}")))?;
    let reads = ProofReads::new(clocks);
    let facts = LootFacts {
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
        luck: 0.0,
    };
    let mut effects = ProofEffects::default();
    let mut dynamic = ProofDynamic;
    let ops = LootOps {
        facts: &facts,
        reads: &reads,
        items: &items,
        dynamic: Some(&mut dynamic),
        effects: &mut effects,
    };
    sequenced_root(sequence, &id, streams, ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::access::ClockId;
    use crate::loot::roll_random::InvalidBound;

    #[test]
    fn dynamic_drops_split_by_max_stack_and_bound_errors_surface() {
        let stacks = run_level(3, None).unwrap().stacks;
        assert_eq!(
            stacks
                .iter()
                .filter(|s| s.item == ItemRow(9))
                .map(|s| s.count)
                .sum::<i32>(),
            80
        );
        assert_eq!(
            run_level(-1, None).err(),
            Some(LootError::Bound(InvalidBound))
        );
    }

    #[test]
    fn list_level_root_modifier_edits_the_whole_list_and_draws_from_the_active_stream() {
        let mut plain = LegacyRandom::new(5);
        let mut modified = LegacyRandom::new(5);
        let base = run_on(3, None, Vec::new(), LootStreams::Given(&mut plain))
            .unwrap()
            .stacks;
        let draw = plain.next_int_bound(4).unwrap();
        let modifier: Arc<dyn LootRootModifier<ProofItems>> = Arc::new(ClockedRootModifier);
        let out = run_on(3, None, vec![modifier], LootStreams::Given(&mut modified)).unwrap();
        assert!(out.refusals.is_empty());
        let out = out.stacks;
        let counts = |stacks: &[ProofStack], row| {
            stacks
                .iter()
                .filter(|s| s.item == row)
                .map(|s| s.count)
                .collect::<Vec<_>>()
        };
        assert_eq!(out.len(), base.len() + 1);
        assert_eq!(counts(&out, ItemRow(7)), vec![5 + draw]);
        let dropped = base.iter().filter(|s| s.item == ItemRow(9)).count();
        assert_eq!(
            counts(&out, ItemRow(9)).iter().sum::<i32>(),
            80 + i32::try_from(dropped).unwrap()
        );
        assert_eq!(plain.next_int(), modified.next_int());
    }

    #[test]
    fn refused_root_modifier_keeps_its_edits_and_draws_and_later_modifiers_still_run() {
        let mut plain = LegacyRandom::new(5);
        let mut modified = LegacyRandom::new(5);
        let base = run_on(3, None, Vec::new(), LootStreams::Given(&mut plain))
            .unwrap()
            .stacks;
        let first = plain.next_int_bound(4).unwrap();
        let second = plain.next_int_bound(4).unwrap();
        let modifiers: Vec<Arc<dyn LootRootModifier<ProofItems>>> = vec![
            Arc::new(RefusingRootModifier),
            Arc::new(ClockedRootModifier),
        ];
        let out = run_on(3, None, modifiers, LootStreams::Given(&mut modified)).unwrap();
        assert_eq!(
            out.refusals,
            vec![RootModifierRefusal {
                index: 0,
                reason: format!("refused after drawing {first}"),
            }]
        );
        let counts = |row| {
            out.stacks
                .iter()
                .filter(|s| s.item == row)
                .map(|s| s.count)
                .collect::<Vec<_>>()
        };
        assert_eq!(out.stacks.len(), base.len() + 2);
        assert_eq!(counts(ItemRow(6)), vec![first + 2]);
        assert_eq!(counts(ItemRow(7)), vec![5 + second]);
        assert_eq!(plain.next_int(), modified.next_int());
    }

    #[test]
    fn fatal_root_modifier_aborts_the_root() {
        let modifiers: Vec<Arc<dyn LootRootModifier<ProofItems>>> = vec![
            Arc::new(RefusingRootModifier),
            Arc::new(FatalRootModifier),
            Arc::new(ClockedRootModifier),
        ];
        let mut random = LegacyRandom::new(5);
        let out = run_on(3, None, modifiers, LootStreams::Given(&mut random));
        assert_eq!(out.err(), Some(LootError::Effect("fatal".into())));
    }

    #[test]
    fn clock_values_reject_a_totals_length_that_differs_from_the_layout() {
        let layout = proof_layout();
        let short: Arc<[i64]> = Arc::from(vec![0; layout.len() - 1]);
        assert_eq!(
            ClockValues::new(layout.clone(), short).err(),
            Some(ClockValuesMismatch {
                layout: layout.len(),
                totals: layout.len() - 1,
            })
        );
        let values = proof_clocks(9).unwrap();
        let day = layout.resolve("proof:day").unwrap();
        assert_eq!(values.total(day), Some(9));
        assert_eq!(values.total_by_name("proof:day"), Some(9));
        assert_eq!(values.total_by_name("proof:unknown"), None);
        assert_eq!(values.total(ClockId::NONE), None);
    }
}
