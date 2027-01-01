//! Engine-side decoding and read-only evaluation of vanilla codec values (`IntProvider`,
//! `BlockStateProvider`, `BlockPredicate`, `HolderSet` for `minecraft:block`) inside mods'
//! custom datapack registries (#5368 part 2).
//!
//! Each load/reload (and each synced client snapshot) builds a fresh [`DatapackVanillaValues`]
//! table with a monotonically increasing non-zero generation number. Handles copied out of
//! `level.datapack_read` carry `(generation, index)`; after `/reload` or a client snapshot swap,
//! any older handle fails with [`mod_api::DatapackValueError::Stale`] rather than panicking.

use super::api_values::TryIntoApi;
use super::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use super::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
use super::{Dim, SideGame};
use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
use mod_api::{
    __private::VanillaValueDecoder, BlockKey, BlockPredicateValue, BlockState,
    BlockStateProviderValue, DatapackValueError, HolderSetValue, IntProviderValue, LevelRef,
    RandomSource as ModRandomSource,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_core::dimension::Dimension as LevelDimension;
use sunrise_core::geometry::{Aabb, Direction, Vec3, VoxelShape};
use sunrise_core::identifier::Identifier;
use sunrise_core::position::BlockPos;
use sunrise_core::random::{
    InvalidBound, LegacyRandom, LevelRandom, PositionalRandom, RandomSource as EngineRandomSource,
};
use sunrise_items::blocks::BlockFacts;
use sunrise_level::biome::Biomes;
use sunrise_level::world::World;
use sunrise_world::fluid::FluidKind;
use sunrise_world::heightmap::HeightmapType;
use sunrise_world::holder_set::{self, HolderLookup};
use sunrise_world::level::{Behaviours, BlockEntityNeighbors, LevelAccess, Ticks};
use sunrise_world::registry::{BlockRegistry, BlockStateId};
use sunrise_world::worldgen::anchor::WorldGenerationContext;
use sunrise_world::worldgen::biome::BiomeId;
use sunrise_world::worldgen::biome_predicate::BiomePredicateBindings;
use sunrise_world::worldgen::block_feature::integer_properties;
use sunrise_world::worldgen::block_predicate::BlockPredicate;
use sunrise_world::worldgen::feature::FeatureWorld;
use sunrise_world::worldgen::placement::{PlacementContext, PlacementQueryError};
use sunrise_world::worldgen::state_provider::{
    BlockStateProvider, StateProviderBindings, StateProviderCatalog,
};
use sunrise_world::worldgen::value_provider::IntProvider;

/// Monotonic non-zero generation counter shared across loads; generation `0` is reserved for
/// unbound handles and never matches any live table.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// One load's decoded vanilla codec values, swapped atomically on `/reload` and client snapshot
/// replacement.
pub struct DatapackVanillaValues {
    generation: u64,
    int_providers: Vec<IntProvider>,
    block_state_providers: Vec<BlockStateProvider>,
    block_predicates: Vec<BlockPredicate>,
    block_holder_sets: Vec<BTreeSet<BlockStateId>>, // LOOKUP
    biome_ids: BTreeMap<String, BiomeId>,           // LOOKUP
}

impl DatapackVanillaValues {
    fn int_provider(&self, value: IntProviderValue) -> Result<&IntProvider, DatapackValueError> {
        if self.generation != value.generation() {
            return Err(DatapackValueError::Stale);
        }
        self.int_providers
            .get(value.index() as usize)
            .ok_or(DatapackValueError::Stale)
    }

    fn block_state_provider(
        &self,
        value: BlockStateProviderValue,
    ) -> Result<&BlockStateProvider, DatapackValueError> {
        if self.generation != value.generation() {
            return Err(DatapackValueError::Stale);
        }
        self.block_state_providers
            .get(value.index() as usize)
            .ok_or(DatapackValueError::Stale)
    }

    fn block_predicate(
        &self,
        value: BlockPredicateValue,
    ) -> Result<&BlockPredicate, DatapackValueError> {
        if self.generation != value.generation() {
            return Err(DatapackValueError::Stale);
        }
        self.block_predicates
            .get(value.index() as usize)
            .ok_or(DatapackValueError::Stale)
    }

    fn block_holder_set(
        &self,
        value: HolderSetValue,
    ) -> Result<&BTreeSet<BlockStateId>, DatapackValueError> {
        if self.generation != value.generation() {
            return Err(DatapackValueError::Stale);
        }
        self.block_holder_sets
            .get(value.index() as usize)
            .ok_or(DatapackValueError::Stale)
    }
}

/// Decodes vanilla codec JSON during `DatapackCandidate::build` or client snapshot
/// re-binding, accumulating live objects into one [`DatapackVanillaValues`] table.
pub struct VanillaValueTableBuilder<'a> {
    generation: u64,
    bindings: StateProviderBindings<'static>,
    catalog: Option<&'a StateProviderCatalog>,
    registries: &'a sunrise_command::Registries,
    block_tags: BTreeMap<String, Vec<String>>, // LOOKUP
    biome_ids: BTreeMap<String, BiomeId>,      // LOOKUP
    int_providers: Vec<IntProvider>,
    block_state_providers: Vec<BlockStateProvider>,
    block_predicates: Vec<BlockPredicate>,
    block_holder_sets: Vec<BTreeSet<BlockStateId>>, // LOOKUP
}

impl<'a> VanillaValueTableBuilder<'a> {
    pub fn new(
        registry: &'static BlockRegistry,
        behaviours: &Behaviours,
        registries: &'a sunrise_command::Registries,
        block_tags: &HashMap<String, HashSet<String>>,
        fluid_tags: &HashMap<String, HashSet<String>>,
        biome_names: &[&str],
        biome_tags: &HashMap<String, HashSet<String>>,
        catalog: Option<&'a StateProviderCatalog>,
    ) -> Result<Self, String> {
        let resolved_block_tags = resolve_block_tags(registry, block_tags);
        let resolved_fluid_tags = resolve_fluid_tags(fluid_tags);
        let biome_ids: BTreeMap<String, BiomeId> = biome_names // LOOKUP
            .iter()
            .enumerate()
            .map(|(i, name)| ((*name).to_owned(), BiomeId(i as u32)))
            .collect();
        let resolved_biome_tags = resolve_biome_tags(&biome_ids, biome_tags);
        let biomes = Arc::new(
            BiomePredicateBindings::new(&biome_ids, &resolved_biome_tags)
                .map_err(|e| format!("biome predicate bindings: {e}"))?,
        );
        let bindings = StateProviderBindings::new(
            registry,
            integer_properties(registry),
            &resolved_block_tags,
        )
        .map_err(|e| format!("state provider bindings: {e}"))?
        .with_bound_properties(behaviours.bound_physical_properties())
        .with_fluid_tags(&resolved_fluid_tags)
        .map_err(|e| format!("fluid predicate bindings: {e}"))?
        .with_biomes(biomes);
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            generation,
            bindings,
            catalog,
            registries,
            block_tags: resolved_block_tags,
            biome_ids,
            int_providers: Vec::new(),
            block_state_providers: Vec::new(),
            block_predicates: Vec::new(),
            block_holder_sets: Vec::new(),
        })
    }

    pub fn finish(self) -> DatapackVanillaValues {
        DatapackVanillaValues {
            generation: self.generation,
            int_providers: self.int_providers,
            block_state_providers: self.block_state_providers,
            block_predicates: self.block_predicates,
            block_holder_sets: self.block_holder_sets,
            biome_ids: self.biome_ids,
        }
    }
}

pub fn resolve_block_tags(
    registry: &BlockRegistry,
    tags: &HashMap<String, HashSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    tags.iter() // ORDER-FREE: collected into a BTreeMap
        .filter_map(|(tag, members)| {
            let key = Identifier::parse(tag).ok()?.to_string();
            let mut entries: Vec<String> = members
                .iter()
                .filter_map(|member| {
                    let canonical = Identifier::parse(member).ok()?.to_string();
                    registry.default_state(&canonical).map(|_| canonical)
                })
                .collect();
            entries.sort_unstable();
            entries.dedup();
            Some((key, entries))
        })
        .collect()
}

fn resolve_fluid_tags(tags: &HashMap<String, HashSet<String>>) -> BTreeMap<String, Vec<String>> {
    tags.iter() // ORDER-FREE: collected into a BTreeMap
        .filter_map(|(tag, members)| {
            let key = Identifier::parse(tag).ok()?.to_string();
            let mut entries: Vec<String> = members
                .iter()
                .filter_map(|member| {
                    let canonical = Identifier::parse(member).ok()?.to_string();
                    FluidKind::from_name(&canonical).map(|_| canonical)
                })
                .collect();
            entries.sort_unstable();
            entries.dedup();
            Some((key, entries))
        })
        .collect()
}

fn resolve_biome_tags(
    biomes: &BTreeMap<String, BiomeId>, // LOOKUP
    tags: &HashMap<String, HashSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    tags.iter() // ORDER-FREE: collected into a BTreeMap
        .filter_map(|(tag, members)| {
            let key = Identifier::parse(tag).ok()?.to_string();
            let mut entries: Vec<String> = members
                .iter()
                .filter_map(|member| {
                    let canonical = Identifier::parse(member).ok()?.to_string();
                    biomes.contains_key(&canonical).then_some(canonical)
                })
                .collect();
            entries.sort_unstable();
            entries.dedup();
            Some((key, entries))
        })
        .collect()
}

struct BlockHolderLookup<'a> {
    registry: &'a BlockRegistry,
    tags: &'a BTreeMap<String, Vec<String>>, // LOOKUP
}

impl HolderLookup for BlockHolderLookup<'_> {
    type Id = BlockStateId;

    fn what(&self) -> &str {
        "block"
    }

    fn registry_key(&self) -> Option<&str> {
        Some("minecraft:block")
    }

    fn entry(&self, id: &str) -> Result<Vec<BlockStateId>, String> {
        let canonical = Identifier::parse(id)
            .map_err(|_| format!("invalid block identifier {id:?}"))?
            .to_string();
        let state = self
            .registry
            .default_state(&canonical)
            .ok_or_else(|| format!("unknown block {canonical}"))?;
        Ok(vec![state])
    }

    fn tag(&self, tag: &str) -> Result<Vec<BlockStateId>, String> {
        let canonical = Identifier::parse(tag)
            .map_err(|_| format!("invalid block tag {tag:?}"))?
            .to_string();
        let members = self
            .tags
            .get(&canonical)
            .ok_or_else(|| format!("missing block tag #{canonical}"))?;
        members
            .iter()
            .map(|name| {
                self.registry
                    .default_state(name)
                    .ok_or_else(|| format!("unknown block {name} in tag #{canonical}"))
            })
            .collect()
    }

    fn all(&self) -> Result<Vec<BlockStateId>, String> {
        let mut defaults = BTreeSet::new(); // LOOKUP
        for index in 0..self.registry.len() {
            if let Some(state) = self.registry.state(BlockStateId(index as u32))
                && let Some(default) = self.registry.default_state(&state.name)
            {
                defaults.insert(default);
            }
        }
        Ok(defaults.into_iter().collect()) // ORDER-FREE: sorted keys
    }

    fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
        let mut names = BTreeSet::new(); // LOOKUP
        for index in 0..self.registry.len() {
            if let Some(state) = self.registry.state(BlockStateId(index as u32)) {
                names.insert(state.name.clone());
            }
        }
        Some(Ok(names.into_iter().collect())) // ORDER-FREE: sorted keys
    }

    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
        let canonical = match Identifier::parse(tag) {
            Ok(id) => id.to_string(),
            Err(_) => return Some(Err(format!("invalid block tag {tag:?}"))),
        };
        self.tags.get(&canonical).cloned().map(Ok)
    }
}

impl VanillaValueDecoder for VanillaValueTableBuilder<'_> {
    fn decode_int_provider(
        &mut self,
        json: &str,
        min: i32,
        max: i32,
    ) -> Result<IntProviderValue, String> {
        let provider = IntProvider::from_json(json).map_err(|e| e.to_string())?;
        // Matches vanilla `IntProviders.validate(minValue, maxValue, value)`.
        let [lo, hi] = provider.bounds();
        if lo < min || hi > max {
            return Err(format!(
                "int provider bounds [{lo}, {hi}] outside [{min}, {max}]"
            ));
        }
        let index = u32::try_from(self.int_providers.len())
            .map_err(|_| "int provider table overflow".to_owned())?;
        self.int_providers.push(provider);
        Ok(IntProviderValue::from_raw(self.generation, index))
    }

    fn decode_block_state_provider(
        &mut self,
        json: &str,
    ) -> Result<BlockStateProviderValue, String> {
        let provider = match self.catalog {
            Some(catalog) => catalog.provider(json, &self.bindings),
            None => BlockStateProvider::from_json(json, &self.bindings),
        }
        .map_err(|e| e.to_string())?;
        let index = u32::try_from(self.block_state_providers.len())
            .map_err(|_| "block state provider table overflow".to_owned())?;
        self.block_state_providers.push(provider);
        Ok(BlockStateProviderValue::from_raw(self.generation, index))
    }

    fn decode_block_predicate(&mut self, json: &str) -> Result<BlockPredicateValue, String> {
        let predicate = BlockPredicate::from_json_with_blocks(json, &self.bindings)
            .map_err(|e| e.to_string())?;
        let index = u32::try_from(self.block_predicates.len())
            .map_err(|_| "block predicate table overflow".to_owned())?;
        self.block_predicates.push(predicate);
        Ok(BlockPredicateValue::from_raw(self.generation, index))
    }

    fn decode_holder_set(&mut self, registry: &str, json: &str) -> Result<HolderSetValue, String> {
        if registry != "minecraft:block" {
            return Err(format!("unsupported holder set registry {registry}"));
        }
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("invalid holder set json: {e}"))?;
        let lookup = BlockHolderLookup {
            registry: self.bindings.registry(),
            tags: &self.block_tags,
        };
        let states: BTreeSet<BlockStateId> = // LOOKUP
            holder_set::resolve(&value, &lookup)?.into_iter().collect();
        let index = u32::try_from(self.block_holder_sets.len())
            .map_err(|_| "holder set table overflow".to_owned())?;
        self.block_holder_sets.push(states);
        Ok(HolderSetValue::from_raw(self.generation, index))
    }

    fn decode_text_component(&mut self, json: &str) -> Result<mod_api::Text, String> {
        text_component_value(json, self.registries)
    }
}

/// Decodes a `TextComponent` field's JSON via `/tellraw`'s `ComponentSerialization.CODEC` walk.
fn text_component_value(
    json: &str,
    registries: &sunrise_command::Registries,
) -> Result<mod_api::Text, String> {
    let text = super::native_text_json::component_from_json(json, registries)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "not a text component".to_owned())?;
    text.try_into_api().map_err(|error| error.to_string())
}

/// Adapts a mod's `&mut dyn mod_api::RandomSource` to `sunrise_core::random::RandomSource`,
/// validating bounds so a custom mod RNG returning out-of-range values never panics engine
/// indexing.
struct ModRandom<'a>(&'a mut dyn ModRandomSource);

/// Unreachable positional factory satisfying `EngineRandomSource::Positional`; neither
/// `IntProvider::sample` nor `BlockStateProvider::get_state` forks a positional random.
struct ModPositional<'a>(std::marker::PhantomData<&'a ()>);

impl<'a> PositionalRandom for ModPositional<'a> {
    type Source = ModRandom<'a>;
    fn at(&self, _: BlockPos) -> Self::Source {
        unreachable!("IntProvider and BlockStateProvider never fork a positional RandomSource")
    }
    fn from_seed(&self, _: i64) -> Self::Source {
        unreachable!("IntProvider and BlockStateProvider never fork a positional RandomSource")
    }
    fn from_hash_of(&self, _: &str) -> Self::Source {
        unreachable!("IntProvider and BlockStateProvider never fork a positional RandomSource")
    }
    fn from_hash_of_utf16(&self, _: &[u16]) -> Self::Source {
        unreachable!("IntProvider and BlockStateProvider never fork a positional RandomSource")
    }
}

impl<'a> EngineRandomSource for ModRandom<'a> {
    type Positional = ModPositional<'a>;

    fn set_seed(&mut self, _seed: i64) {}

    fn next_int(&mut self) -> i32 {
        self.0.next_int()
    }

    fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> {
        if bound <= 0 {
            return Err(InvalidBound);
        }
        let value = self.0.next_int_bound(bound);
        if !(0..bound).contains(&value) {
            return Err(InvalidBound);
        }
        Ok(value)
    }

    fn next_long(&mut self) -> i64 {
        self.0.next_long()
    }

    fn next_boolean(&mut self) -> bool {
        self.0.next_boolean()
    }

    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.0.next_double()
    }

    fn next_gaussian(&mut self) -> f64 {
        self.0.next_gaussian()
    }

    fn fork_positional(&mut self) -> Self::Positional {
        ModPositional(std::marker::PhantomData)
    }

    fn fork(&mut self) -> Self {
        unreachable!("IntProvider and BlockStateProvider never fork a RandomSource")
    }
}

/// Read-only `LevelAccess` over one loaded `World` column, used only by `BlockPredicate::WouldSurvive`
/// (`Behaviours::can_survive`). Never writes.
struct ReadOnlyLevel<'a> {
    world: &'a World,
    facts: &'a BlockFacts,
    biomes: &'a Biomes,
    dimension: LevelDimension,
    /// `BiomeManager`'s zoom of the level the read names, for `LevelReader::getBiome`.
    zoom: sunrise_core::biome::BiomeZoom,
    sea_level: i32,
    game_time: i64,
    /// Only `LevelAccess::random` asks for it. `WouldSurvivePredicate.test` calls
    /// `BlockState.canSurvive(LevelReader, BlockPos)`, which takes no random and draws none, and
    /// `can_survive` never reads this stream, so its seed is not observable.
    random: LevelRandom,
}

impl BlockEntityNeighbors for ReadOnlyLevel<'_> {}

impl LevelAccess for ReadOnlyLevel<'_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world.block(pos.x, pos.y, pos.z)
    }

    fn set_raw(&mut self, _pos: BlockPos, _state: BlockStateId) -> Option<BlockStateId> {
        None
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }

    fn random(&mut self) -> &mut LevelRandom {
        &mut self.random
    }

    fn game_time(&self) -> i64 {
        self.game_time
    }

    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }

    fn max_y(&self) -> i32 {
        self.world.shape.max_y()
    }

    fn sea_level(&self) -> i32 {
        self.sea_level
    }

    fn sky_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) >> 4)
    }

    fn block_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) & 0x0f)
    }

    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world.world_surface(x, z, |s| self.facts.is_air(s))
    }

    fn biome_name(&self, pos: BlockPos) -> Option<&str> {
        self.world
            .biome_name_at(self.zoom, self.biomes, pos.x, pos.y, pos.z)
    }

    fn dimension(&self) -> LevelDimension {
        self.dimension
    }
}

/// Side-specific state and obstruction hooks for datapack vanilla-value evaluation.
pub trait DatapackValuesSide<'g>: SideGame<'g> {
    fn active_datapack_vanilla_values(&self) -> Option<&DatapackVanillaValues>;
    fn datapack_block_tags(&self) -> &HashMap<String, HashSet<String>>;
    fn is_datapack_block_unobstructed(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        world: &World,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError>;
}

/// Shared cell AABB and lazy block-shape blocker predicate for `is_datapack_block_unobstructed`.
pub fn datapack_cell_and_blocker(position: [i32; 3]) -> (Aabb, impl FnMut(Aabb) -> bool) {
    let cell = Aabb::new(
        Vec3::new(
            f64::from(position[0]),
            f64::from(position[1]),
            f64::from(position[2]),
        ),
        Vec3::new(
            f64::from(position[0]) + 1.0,
            f64::from(position[1]) + 1.0,
            f64::from(position[2]) + 1.0,
        ),
    );
    let mut cell_shape: Option<VoxelShape> = None;
    let obstructs = move |blocker: Aabb| {
        if !blocker.intersects(cell) {
            return false;
        }
        let shape = cell_shape.get_or_insert_with(|| {
            VoxelShape::block().moved(Vec3::new(
                f64::from(position[0]),
                f64::from(position[1]),
                f64::from(position[2]),
            ))
        });
        sunrise_sim::mobs::spawn_selection::blocks_spawn_shape(shape, cell, blocker)
    };
    (cell, obstructs)
}

/// Active-world entity obstruction check shared by both sides.
pub fn datapack_active_world_entities_unobstructed<'g, G: SideGame<'g>>(
    lp: &crate::game::Turn<G::TurnSide>,
    game: &G,
    level: LevelRef,
    cell: Aabb,
    mut obstructs: impl FnMut(Aabb) -> bool,
    skip_mob: impl Fn(mod_api::EntityRef, &sunrise_sim::mobs::Mob) -> bool,
) -> Result<bool, PlacementQueryError> {
    let mut mob_obstructs = false;
    let _ = game
        .level_visit_entities_in(
            lp,
            level,
            cell.min_position().components(),
            cell.max_position().components(),
            &mut |entity| {
                let Some(key) = game.side_entity_key(lp, entity) else {
                    return std::ops::ControlFlow::Continue(());
                };
                let Some(mob) = lp.common.lv.bodies.mobs.get(key) else {
                    return std::ops::ControlFlow::Continue(());
                };
                let Some(base) = game.side_entity_base(lp, key) else {
                    return std::ops::ControlFlow::Continue(());
                };
                if !base.is_removed() && !skip_mob(entity, mob) && obstructs(mob.bounds(base)) {
                    mob_obstructs = true;
                    return std::ops::ControlFlow::Break(());
                }
                std::ops::ControlFlow::Continue(())
            },
        )
        .map_err(|_| PlacementQueryError::Unavailable)?;
    if mob_obstructs {
        return Ok(false);
    }
    Ok(!game.side_obstruction_tail(lp, obstructs))
}

/// Whether `obstructs` hits the dragon body or any non-mob `blocksBuilding` entity, in that order; mobs are the caller's search.
pub fn obstruction_tail<O: sunrise_sim::store::column::OccupantKey>(
    store: &sunrise_sim::store::entity_store::EntityStore<O>,
    bodies: &crate::game::resident_state::LevelBodies,
    mut obstructs: impl FnMut(Aabb) -> bool,
) -> bool {
    if bodies
        .dragons
        .iter()
        .next()
        .is_some_and(|(_, dragon)| obstructs(dragon.body_bounds()))
    {
        return true;
    }
    bodies
        .non_mob_building_blocker_boxes(
            store,
            bodies.carts.iter().filter_map(|(key, _)| store.bounds(key)),
        )
        .any(obstructs)
}

/// Read-only `FeatureWorld + PlacementContext` view over a live level (server active/parked or
/// client level) for evaluating `BlockPredicate::test` and `BlockStateProvider::get_state`.
pub struct DatapackReadWorld<'a, 'g, G: DatapackValuesSide<'g>> {
    game: &'a G,
    level: LevelRef,
    world: &'a World,
    behaviours: &'a Behaviours,
    registry: &'static BlockRegistry,
    facts: &'a BlockFacts,
    biomes: &'a Biomes,
    /// `BiomeManager`'s zoom of the level the read names, for `LevelReader::getBiome`.
    zoom: sunrise_core::biome::BiomeZoom,
    biome_ids: &'a BTreeMap<String, BiomeId>, // LOOKUP
    block_tags: &'a HashMap<String, HashSet<String>>,
    dimension: LevelDimension,
    sea_level: i32,
    _marker: std::marker::PhantomData<&'g ()>,
    pub lp: &'a crate::game::Turn<G::TurnSide>,
}

impl<'g, G: DatapackValuesSide<'g>> FeatureWorld for DatapackReadWorld<'_, 'g, G> {
    type Error = PlacementQueryError;

    fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        Ok(self.world.block(position[0], position[1], position[2]))
    }

    fn set_block(
        &mut self,
        _position: [i32; 3],
        _state: BlockStateId,
        _flags: i32,
    ) -> Result<bool, Self::Error> {
        Err(PlacementQueryError::Unavailable)
    }
}

impl<'g, G: DatapackValuesSide<'g>> PlacementContext for DatapackReadWorld<'_, 'g, G> {
    fn block_registry(&self) -> Option<&'static BlockRegistry> {
        Some(self.registry)
    }

    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        Ok(self.world.block(position[0], position[1], position[2]))
    }

    fn block_survives(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let mut level = ReadOnlyLevel {
            world: self.world,
            facts: self.facts,
            biomes: self.biomes,
            dimension: self.dimension,
            zoom: self.zoom,
            sea_level: self.sea_level,
            game_time: self.game.common().level_data.game_time,
            random: LevelRandom::for_level(LegacyRandom::new(0)),
        };
        let mut ticks = Ticks::default();
        Ok(self.behaviours.can_survive(
            &mut level,
            &mut ticks,
            BlockPos::new(position[0], position[1], position[2]),
            state,
        ))
    }

    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.world.block(position[0], position[1], position[2]);
        Ok(self.behaviours.is_face_sturdy(state, direction))
    }

    fn unobstructed_block(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        self.game
            .is_datapack_block_unobstructed(self.lp, self.level, self.world, position)
    }

    fn biome_identity(&mut self, position: [i32; 3]) -> Result<BiomeId, PlacementQueryError> {
        let name = self
            .world
            .biome_name_at(
                self.zoom,
                self.biomes,
                position[0],
                position[1],
                position[2],
            )
            .ok_or(PlacementQueryError::Unavailable)?;
        self.biome_ids
            .get(name)
            .copied()
            .ok_or(PlacementQueryError::Unavailable)
    }

    fn block_matches_tag(
        &mut self,
        position: [i32; 3],
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.world.block(position[0], position[1], position[2]);
        let Some(info) = self.registry.state(state) else {
            return Ok(false);
        };
        let key = tag.trim_start_matches('#');
        let canonical = Identifier::parse(key)
            .map(|id| id.to_string())
            .unwrap_or_else(|_| key.to_owned());
        Ok(self
            .block_tags
            .get(&canonical)
            .is_some_and(|members| members.contains(&info.name)))
    }

    fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.world.shape.max_y() - 1)
    }

    fn sea_level(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sea_level)
    }

    fn generation(&self) -> WorldGenerationContext {
        let min_y = self.world.shape.min_y;
        WorldGenerationContext::new(min_y, self.world.shape.max_y() - min_y, self.sea_level)
    }

    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.world.shape.min_y)
    }

    fn height(
        &mut self,
        _kind: HeightmapType,
        _x: i32,
        _z: i32,
    ) -> Result<i32, PlacementQueryError> {
        Err(PlacementQueryError::Unavailable)
    }
}

pub trait GameDatapackValues<'g>: DatapackValuesSide<'g> {
    fn datapack_read_world<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        table: &'a DatapackVanillaValues,
    ) -> Result<DatapackReadWorld<'a, 'g, Self>, DatapackValueError>
    where
        Self: Sized,
        'g: 'a,
    {
        let common = self.common();
        let world = self
            .native_level_read_world(lp, level)
            .ok_or(DatapackValueError::Unavailable)?;
        let zoom = self
            .native_level_biome_zoom(lp, level)
            .ok_or(DatapackValueError::Unavailable)?;
        let dimension = Dim::try_from_id(level.dimension_id())
            .ok_or(DatapackValueError::Unavailable)?
            .level();
        let sea_level = Dim::sea_level_of_id(level.dimension_id());
        let biomes = common
            .world_biomes
            .as_deref()
            .unwrap_or_else(|| common.res.biomes());
        let block_tags = self.datapack_block_tags();
        Ok(DatapackReadWorld {
            game: self,
            level,
            world,
            behaviours: common.res.behaviours(),
            registry: common.pack.assets.registry,
            facts: common.res.facts(),
            biomes,
            zoom,
            biome_ids: &table.biome_ids,
            block_tags,
            dimension,
            sea_level,
            _marker: std::marker::PhantomData,
            lp,
        })
    }

    fn datapack_int_provider_sample(
        &self,
        value: IntProviderValue,
        random: &mut dyn ModRandomSource,
    ) -> Result<i32, DatapackValueError> {
        let table = self
            .active_datapack_vanilla_values()
            .ok_or(DatapackValueError::Stale)?;
        let provider = table.int_provider(value)?;
        provider
            .sample(&mut ModRandom(random))
            .map_err(|_| DatapackValueError::EvaluationFailed)
    }

    fn datapack_block_state_provider_state(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        value: BlockStateProviderValue,
        level: LevelRef,
        random: &mut dyn ModRandomSource,
        pos: [i32; 3],
    ) -> Result<BlockState, DatapackValueError>
    where
        Self: Sized,
    {
        let table = self
            .active_datapack_vanilla_values()
            .ok_or(DatapackValueError::Stale)?;
        let provider = table.block_state_provider(value)?;
        let mut view = self.datapack_read_world(lp, level, table)?;
        let state = provider
            .get_state(&mut view, &mut ModRandom(random), pos)
            .map_err(|err| match err {
                sunrise_world::worldgen::state_provider::StateProviderError::Query(_)
                | sunrise_world::worldgen::state_provider::StateProviderError::World(_) => {
                    DatapackValueError::Unavailable
                }
                _ => DatapackValueError::EvaluationFailed,
            })?;
        state
            .try_into_api()
            .map_err(|_| DatapackValueError::EvaluationFailed)
    }

    fn datapack_block_predicate_test(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        value: BlockPredicateValue,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<bool, DatapackValueError>
    where
        Self: Sized,
    {
        let table = self
            .active_datapack_vanilla_values()
            .ok_or(DatapackValueError::Stale)?;
        let predicate = table.block_predicate(value)?;
        let mut view = self.datapack_read_world(lp, level, table)?;
        predicate
            .test(&mut view, pos)
            .map_err(|_| DatapackValueError::Unavailable)
    }

    fn datapack_holder_set_contains(
        &self,
        value: HolderSetValue,
        block: BlockKey,
    ) -> Result<bool, DatapackValueError> {
        let table = self
            .active_datapack_vanilla_values()
            .ok_or(DatapackValueError::Stale)?;
        let set = table.block_holder_set(value)?;
        let default = self
            .common()
            .block_state_default(block)
            .ok_or(DatapackValueError::UnknownBlock)?;
        Ok(set.contains(&default))
    }
}

impl<'g, G: DatapackValuesSide<'g>> GameDatapackValues<'g> for G {}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{LegacyRandomSource, RandomSource};

    /// Every quart cell of chunk `(cx, cz)` holds `biome`.
    fn paint_chunk(world: &mut World, cx: i32, cz: i32, biome: u16) {
        let mut chunk = sunrise_level::chunk::Chunk::empty(cx, cz);
        for qy in 0..chunk.sections.len() as i32 * 4 {
            for qz in 0..4 {
                for qx in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, biome);
                }
            }
        }
        world.chunks.insert((cx, cz), Arc::new(chunk));
    }

    /// At seed 12345, `(16, 64, 8)` zooms into chunk `0 0`, so `ReadOnlyLevel::biome_name` reads the neighbour.
    #[test]
    fn read_only_level_biome_name_follows_the_biome_zoom() {
        use serde_json::json;
        use sunrise_core::biome::{BiomeZoom, obfuscate_seed};

        let mut world = World::new(BlockStateId(0), 12345);
        // Chunk 0 0 is plains (id 0), chunk 1 0 is desert (id 1).
        paint_chunk(&mut world, 0, 0, 0);
        paint_chunk(&mut world, 1, 0, 1);
        let biomes = Biomes::from_jsons(&[
            ("minecraft:plains", json!({})),
            ("minecraft:desert", json!({})),
        ]);
        let facts = BlockFacts {
            states: Vec::new(),
            air: BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
        };
        let level = ReadOnlyLevel {
            world: &world,
            facts: &facts,
            biomes: &biomes,
            dimension: LevelDimension::Overworld,
            zoom: BiomeZoom::new(obfuscate_seed(12345)),
            sea_level: 63,
            game_time: 0,
            random: LevelRandom::for_level(LegacyRandom::new(0)),
        };
        // The block's own quart is chunk 1 0's desert...
        assert_eq!(world.noise_biome(16, 64, 8), Some(1));
        // ...but the zoom picks chunk 0 0, and a block that keeps to chunk 1 0 stays desert.
        assert_eq!(
            level.biome_name(BlockPos::new(16, 64, 8)),
            Some("minecraft:plains")
        );
        assert_eq!(
            level.biome_name(BlockPos::new(17, 64, 8)),
            Some("minecraft:desert")
        );
        assert_eq!(level.biome_name(BlockPos::new(40, 64, 8)), None);
    }

    /// A hostile mod RNG that returns an out-of-range value from `next_int_bound`: must return
    /// `EvaluationFailed` rather than panicking inside engine indexing.
    struct HostileRng;
    impl RandomSource for HostileRng {
        fn next_int(&mut self) -> i32 {
            0
        }
        fn next_int_bound(&mut self, bound: i32) -> i32 {
            bound
        }
        fn next_long(&mut self) -> i64 {
            0
        }
        fn next_boolean(&mut self) -> bool {
            false
        }
        fn next_float(&mut self) -> f32 {
            0.0
        }
        fn next_double(&mut self) -> f64 {
            0.0
        }
        fn next_gaussian(&mut self) -> f64 {
            0.0
        }
    }

    /// #7676: a `TextComponent` field decodes through `/tellraw`'s codec walk and refuses invalid components and item-hover patches.
    #[test]
    fn a_component_field_reads_through_the_codec_walk() {
        use mod_api::text::{TextContent, TextHover};
        let registries = sunrise_command::Registries::default();
        let named = text_component_value(r#"{"translate": "upgrade.example.energy"}"#, &registries)
            .unwrap();
        assert_eq!(
            named.content,
            TextContent::Translatable {
                key: "upgrade.example.energy".into(),
                fallback: None,
                arguments: Vec::new(),
            }
        );
        assert_eq!(
            text_component_value(r#""Hello""#, &registries)
                .unwrap()
                .content,
            TextContent::Literal("Hello".into())
        );
        let styled = text_component_value(
            r#"{"text": "Hi ", "color": "gold", "extra": [{"text": "there", "bold": true}]}"#,
            &registries,
        )
        .unwrap();
        assert_eq!(styled.style.color.as_deref(), Some("gold"));
        assert_eq!(styled.children.len(), 1);
        let hovered = text_component_value(
            r#"{"text": "Sword", "hover_event": {"action": "show_item", "id": "minecraft:stone", "components": {"minecraft:custom_name": {"text": "Blade", "bold": true}, "minecraft:damage": 5, "!minecraft:unbreakable": {}}}}"#,
            &registries,
        )
        .unwrap();
        assert!(matches!(
            &hovered.style.hover,
            Some(TextHover::Item {
                id,
                count: 1,
                components: Some(_),
            }) if id == "minecraft:stone"
        ));
        // Not components: empty object/list, wrong content type, or invalid DataComponentPatch.CODEC item-hover patches.
        for refused in [
            "{}",
            "[]",
            r#"{"text": 5}"#,
            r#"{"text": "bad", "hover_event": {"action": "show_item", "id": "minecraft:stone", "components": {"minecraft:custom_name": {}}}}"#,
            r#"{"text": "bad", "hover_event": {"action": "show_item", "id": "minecraft:stone", "components": {"minecraft:damage": "x"}}}"#,
            r#"{"text": "bad", "hover_event": {"action": "show_item", "id": "minecraft:stone", "components": {"damage": 1, "minecraft:damage": 2}}}"#,
            r#"{"text": "bad", "hover_event": {"action": "show_item", "id": "minecraft:stone", "components": {"minecraft:creative_slot_lock": {}}}}"#,
        ] {
            assert_eq!(
                text_component_value(refused, &registries).unwrap_err(),
                "not a text component",
                "{refused}"
            );
        }
    }

    #[test]
    fn text_component_list_translation_and_style_roundtrip_through_entry_and_snapshot() {
        use mod_api::text::{Text, TextContent};
        use mod_api::{
            DatapackCandidate, DatapackField, DatapackFieldKind, DatapackRegistryDeclaration,
            DatapackRegistrySet, DatapackRegistrySync, DatapackSnapshot, DatapackValue,
        };

        struct TextOnlyDecoder<'a>(&'a sunrise_command::Registries);
        impl VanillaValueDecoder for TextOnlyDecoder<'_> {
            fn decode_int_provider(
                &mut self,
                _: &str,
                _: i32,
                _: i32,
            ) -> Result<IntProviderValue, String> {
                Err("unused".into())
            }
            fn decode_block_state_provider(
                &mut self,
                _: &str,
            ) -> Result<BlockStateProviderValue, String> {
                Err("unused".into())
            }
            fn decode_block_predicate(&mut self, _: &str) -> Result<BlockPredicateValue, String> {
                Err("unused".into())
            }
            fn decode_holder_set(&mut self, _: &str, _: &str) -> Result<HolderSetValue, String> {
                Err("unused".into())
            }
            fn decode_text_component(&mut self, json: &str) -> Result<Text, String> {
                text_component_value(json, self.0)
            }
        }

        let registries = sunrise_command::Registries::default();
        let default_desc = Text::translate("upgrade.example.desc", Vec::new());
        let schema = DatapackRegistryDeclaration {
            mod_id: "example".into(),
            key: "example:upgrade".into(),
            fields: vec![
                DatapackField::required("display_name", DatapackFieldKind::TextComponent),
                DatapackField::with_default(
                    "description",
                    DatapackFieldKind::TextComponent,
                    DatapackValue::text_component(default_desc.clone()),
                ),
            ],
            sync: DatapackRegistrySync::Required,
        };
        let declarations = std::slice::from_ref(&schema);
        let files = vec![(
            "data/example/example/upgrade/energy.json".to_owned(),
            vec![(
                "pack".to_owned(),
                br#"{"display_name":[{"translate":"upgrade.example.energy","color":"gold","bold":true,"with":["+50%"]},{"text":" active","italic":true}]}"#.to_vec(),
            )],
        )];

        let candidate =
            DatapackCandidate::build(declarations, &files, &mut TextOnlyDecoder(&registries))
                .unwrap();
        let server_set = DatapackRegistrySet::from_candidate(candidate);
        let snapshot = server_set.snapshot_for(declarations, declarations).unwrap();
        let decoded = DatapackSnapshot::decode(&snapshot.encode().unwrap()).unwrap();
        let client_set = DatapackRegistrySet::received(decoded.candidate(declarations).unwrap());

        let entry = client_set
            .get("example:upgrade", "example:energy")
            .expect("synced entry");
        let display = entry
            .get("display_name")
            .and_then(DatapackValue::as_text_component)
            .expect("decoded display_name");
        assert_eq!(
            display.content,
            TextContent::Translatable {
                key: "upgrade.example.energy".into(),
                fallback: None,
                arguments: vec![Text::literal("+50%")],
            }
        );
        assert_eq!(display.style.color.as_deref(), Some("gold"));
        assert_eq!(display.style.bold, Some(true));
        assert_eq!(display.children.len(), 1);
        assert_eq!(
            display.children[0].content,
            TextContent::Literal(" active".into())
        );
        assert_eq!(display.children[0].style.italic, Some(true));
        assert_eq!(
            entry
                .get("description")
                .and_then(DatapackValue::as_text_component),
            Some(&default_desc)
        );
    }

    #[test]
    fn datapack_vanilla_values_table_rejects_stale_and_hostile_rng() {
        let table = DatapackVanillaValues {
            generation: 2,
            int_providers: vec![
                IntProvider::from_json(
                    r#"{"type":"minecraft:uniform","min_inclusive":1,"max_inclusive":4}"#,
                )
                .unwrap(),
            ],
            block_state_providers: Vec::new(),
            block_predicates: vec![
                BlockPredicate::from_json(r#"{"type":"minecraft:true"}"#).unwrap(),
            ],
            block_holder_sets: vec![BTreeSet::from([BlockStateId(7)])],
            biome_ids: BTreeMap::new(),
        };
        // Earlier generation and out-of-bounds index both return Stale.
        assert_eq!(
            table.int_provider(IntProviderValue::from_raw(1, 0)).err(),
            Some(DatapackValueError::Stale)
        );
        assert_eq!(
            table.int_provider(IntProviderValue::from_raw(2, 1)).err(),
            Some(DatapackValueError::Stale)
        );
        assert_eq!(
            table
                .block_state_provider(BlockStateProviderValue::from_raw(1, 0))
                .err(),
            Some(DatapackValueError::Stale)
        );
        assert_eq!(
            table
                .block_predicate(BlockPredicateValue::from_raw(1, 0))
                .err(),
            Some(DatapackValueError::Stale)
        );
        assert_eq!(
            table.block_holder_set(HolderSetValue::from_raw(1, 0)).err(),
            Some(DatapackValueError::Stale)
        );
        // Live generation succeeds, and a hostile RNG returns Err without panicking.
        let provider = table
            .int_provider(IntProviderValue::from_raw(2, 0))
            .unwrap();
        let mut hostile = HostileRng;
        assert!(provider.sample(&mut ModRandom(&mut hostile)).is_err());
        let mut ok_rng = LegacyRandomSource::new(42);
        let value = provider.sample(&mut ModRandom(&mut ok_rng)).unwrap();
        assert!((1..=4).contains(&value));
    }
}
