//! Server-side vanilla block behaviour: `Level.setBlock` with neighbour and
//! shape-update propagation, scheduled block/fluid ticks, random ticks,
//! placement (`getStateForPlacement`) and interaction (`useWithoutItem`).
//!
//! The library is client-agnostic. A game owns its chunk storage and exposes
//! it through [`LevelAccess`]; it also owns one [`Ticks`] per level (scheduled
//! tick queues, the in-flight neighbour-update queue and the random-tick LCG).
//! [`Behaviours`] holds immutable tables loaded once from the pinned client
//! resources (`block-behaviours.json`, `gameplay-facts.json`,
//! `block-tags.json`, `cached-collision.nbt`; see
//! `crates/sunrise-prepare`).
//!
//! # Driving a level
//!
//! Per server tick, in vanilla order (`ServerLevel.tick`):
//! 1. [`Behaviours::tick_scheduled`] runs due block ticks then fluid ticks
//!    (`blockTicks.tick(time, 65536, ...)`, then `fluidTicks`).
//! 2. For every ticking chunk, [`Behaviours::tick_chunk_random`] performs
//!    `ServerLevel.tickChunk`'s random ticks: for each non-empty section,
//!    `randomTickSpeed` (game rule, default 3) positions are drawn with
//!    `Level.getBlockRandomPos` and randomly-ticking block and fluid states are
//!    ticked. The caller says which sections are randomly ticking when each is
//!    reached (vanilla counts randomly-ticking states per section);
//!    [`Behaviours::random_tick`] ticks a single position.
//! 3. [`Behaviours::run_block_events`] runs queued block events (pistons),
//!    then (after entities) [`Behaviours::tick_block_entities`] advances
//!    moving pistons ([`Ticks::moving_pistons`]).
//! 4. Player actions call [`Behaviours::place_block`] /
//!    [`Behaviours::use_without_item`] / [`Behaviours::destroy_block`].
//!
//! Every block mutation goes through [`Behaviours::set_block`] with vanilla's
//! update flags ([`flags`]). The library writes storage only through
//! [`LevelAccess::set_raw`]; the caller updates heightmaps, light, block
//! entities and render meshes for the written position.
//!
//! Side effects the library cannot perform (sounds, particles, item drops,
//! spawning falling-block or TNT entities, growing trees) are reported as
//! [`LevelEvent`]s through [`LevelAccess::emit`], in vanilla call order.
//!
//! Randomness is drawn from [`LevelAccess::random`] (vanilla `level.random`, a
//! `LegacyRandomSource`) in the same order as vanilla.
//!
//! # Integration sketch
//!
//! ```ignore
//! use sunrise_world::level::{self, Behaviours, LevelAccess, LevelEvent, PlaceContext, PlacementSource, Ticks, flags};
//!
//! struct GameLevel { chunks: Chunks, random: LevelRandom, time: i64, events: Vec<LevelEvent> }
//! impl level::BlockEntityNeighbors for GameLevel {}
//! impl LevelAccess for GameLevel {
//!     fn block_state(&self, pos: BlockPos) -> BlockStateId { self.chunks.get(pos) }
//!     fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
//!         let old = self.chunks.set(pos, state)?; // also mark light/heightmap/mesh dirty
//!         Some(old)
//!     }
//!     fn is_loaded(&self, pos: BlockPos) -> bool { self.chunks.contains(pos.chunk()) }
//!     fn random(&mut self) -> &mut LevelRandom { &mut self.random }
//!     fn game_time(&self) -> i64 { self.time }
//!     fn block_light(&self, pos: BlockPos) -> i32 { self.chunks.block_light(pos) }
//!     fn sky_light(&self, pos: BlockPos) -> i32 { self.chunks.sky_light(pos) }
//!     fn emit(&mut self, event: LevelEvent) { self.events.push(event) }
//! }
//!
//! let registry = level::data::load_registry(&resources)?;
//! let behaviours = Behaviours::load(&registry, &resources)?;
//! let mut ticks = Ticks::new(seed as i32);
//! ticks.add_empty_chunk(chunk_pos)?;          // when a chunk loads (remove_chunk on unload)
//!
//! // Every server tick:
//! level.time += 1;
//! behaviours.tick_scheduled(&mut level, &mut ticks);
//! for chunk in ticking_chunks {
//!     behaviours.tick_chunk_random(&mut level, &mut ticks, chunk, |level, from| level.next_ticking_section(chunk, from));
//! }
//! behaviours.run_block_events(&mut level, &mut ticks);
//! /* tick entities */
//! behaviours.tick_block_entities(&mut level, &mut ticks);
//! for event in level.events.drain(..) { /* play sounds, spawn drops/falling blocks, grow trees */ }
//!
//! // Player actions:
//! behaviours.place_block(&mut level, &mut ticks, &PlaceContext { clicked_pos, face, hit, inside: false,
//!     source: PlacementSource::Player { yaw, pitch, sneaking, rotation: None }, item: "minecraft:oak_stairs".into(),
//!     can_use_game_master_blocks: false });
//! let state = level.block_state(pos);
//! let block_hit = sunrise_core::geometry::BlockHit { block: pos, direction: face, location: hit, inside: false };
//! behaviours.use_without_item(&mut level, &mut ticks, state, block_hit, player_context);
//! behaviours.player_destroy_block(&mut level, &mut ticks, pos, creative, correct_tool, None);
//! // Falling-block entity landed:
//! behaviours.falling_block_landed(&mut level, &mut ticks, landing_pos, carried_state, false);
//! ```
use crate::{
    dimension_type::DimensionFacts,
    fluid::{FluidBlockBindings, FluidKind, FluidState},
    registry::{BlockRegistry, BlockStateId},
};
use std::{collections::HashMap, io, path::Path, sync::Arc, sync::RwLock};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::{
    LevelKey,
    geometry::{Aabb, Direction, VoxelShape},
    position::{BlockPos, ChunkPos},
    random::LevelRandom,
};
use sunrise_core::{
    connection_kind::ConnectionKind, dimension::Dimension, neighbour_update::NeighbourUpdate,
};

pub use block_maps::{BlockMapValue, BlockMaps};
pub mod classes;
pub mod data;
pub mod states;
pub mod ticks;

mod block_maps;
mod bonemeal;
mod buckets;
mod creaking;
mod falling;
mod feature_world;
pub mod fluid_interactions;
mod fluids;
mod growth;
mod hooks;
mod interact;
pub mod pistons;
mod place;
pub mod portal;
pub mod portal_travel;
mod query;
pub(crate) use query::data_2d;
pub mod orientation;
mod rails;
pub use rails::RailShape;
mod redstone;
pub mod removal;
pub mod sculk;
mod shapes;
mod shelf;
pub mod signal_access;
mod signals;
mod speleothem;
mod survive;
mod switches;
mod tick;
mod timeline;
mod update;
pub use update::BlockWrite;
pub mod weather;

#[cfg(test)]
#[path = "tests/connections.rs"]
mod connection_tests;
#[cfg(test)]
mod fertile_tests;
#[cfg(test)]
mod fire_tests;
#[cfg(test)]
mod growth_tests;
#[cfg(test)]
mod infiniburn_tests;
#[cfg(test)]
mod piston_carry_tests;
#[cfg(test)]
mod sculk_vein_water_tests;
#[cfg(test)]
mod soil_survival_bench;
#[cfg(test)]
#[path = "tests/state_change.rs"]
mod state_change_tests;
#[cfg(test)]
mod survive_tests;
#[cfg(test)]
mod tests;

pub use bonemeal::{BonemealCheck, TemplateSettings};
pub use buckets::{
    BucketContent, Douse, Drain, FluidChange, FluidWrite, LiquidUser, PlacedLiquid, fluid_bucket,
    fluid_empty_sound, fluid_pickup_sound,
};
pub use data::{BlockData, ItemBinding, ItemKind, Named, Props, PushReaction, StateFacts, Tags};
pub use falling::Landing;
pub use fluids::{
    fluid_can_be_replaced_with, fluid_drip_particle, fluid_explosion_resistance,
    fluid_randomly_ticks, fluid_tick_delay,
};

/// A write a block's part asks for when an entity lands on it (`Block.fallOn`'s own
/// `setBlockAndUpdate` or `destroyBlock`), at the block the entity landed on. The level
/// applies each once the entity's batch has ticked, in the order asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LandingWrite {
    /// `Level.setBlockAndUpdate(pos, state)`: farmland turned to dirt.
    SetBlock(BlockStateId),
    /// `Level.destroyBlock(pos, drop)`: a turtle egg broken, with its drops or without.
    DestroyBlock {
        /// Whether the block drops its resources.
        drop: bool,
    },
}
pub use interact::{InteractionResult, PlayerContext, PlayerEffect, UseBranch, hit_slot};
pub use pistons::{BlockEventData, MovingPiston};
pub use place::{
    AppliedPlacement, DirectionalRefusal, PlaceContext, PlaceOutcome, PlacementContext,
    PlacementPreview, PlacementSource, ResolvedPlacement,
};
pub use portal::PortalShape;
pub use states::{BlockId, PropKey, StateTable};
pub use tick::{Precipitation, PrecipitationKind, RandomTickMask};
pub use ticks::Ticks;

/// `Block.UPDATE_*` flags accepted by [`Behaviours::set_block`].
pub mod flags {
    pub const UPDATE_NEIGHBORS: i32 = 1;
    pub const UPDATE_CLIENTS: i32 = 2;
    pub const UPDATE_INVISIBLE: i32 = 4;
    /// Read only by a client's level, which rebuilds the section at once.
    pub const UPDATE_IMMEDIATE: i32 = 8;
    pub const UPDATE_KNOWN_SHAPE: i32 = 16;
    pub const UPDATE_SUPPRESS_DROPS: i32 = 32;
    pub const UPDATE_MOVE_BY_PISTON: i32 = 64;
    pub const UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE: i32 = 128;
    pub const UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS: i32 = 256;
    pub const UPDATE_SKIP_ON_PLACE: i32 = 512;
    pub const UPDATE_NONE: i32 = 260;
    pub const UPDATE_ALL: i32 = 3;
    pub const UPDATE_ALL_IMMEDIATE: i32 = 11;
    pub const UPDATE_SKIP_ALL_SIDEEFFECTS: i32 = 816;
    /// `Block.UPDATE_LIMIT`, the recursion budget of shape updates.
    pub const UPDATE_LIMIT: i32 = 512;
}

/// The sea level of a built-in level (a custom level gets the Overworld's).
pub fn vanilla_sea_level(level: LevelKey) -> i32 {
    match level {
        LevelKey::NETHER => 32,
        LevelKey::END => 0,
        _ => 63,
    }
}

#[derive(Default)]
struct SeaLevels(FxHashMap<LevelKey, i32>); // LOOKUP

impl SeaLevels {
    fn set(&mut self, levels: Vec<(LevelKey, i32)>) {
        self.0 = levels.into_iter().collect();
    }

    fn register(&mut self, level: LevelKey, sea_level: i32) {
        self.0.insert(level, sea_level);
    }

    fn registered(&self, level: LevelKey) -> Option<i32> {
        self.0.get(&level).copied()
    }

    fn sea_level_of(&self, level: LevelKey) -> i32 {
        self.registered(level)
            .unwrap_or_else(|| vanilla_sea_level(level))
    }
}

/// The sea level each level's generator builds with (`ChunkGenerator.getSeaLevel`), by level key.
/// Filled when a world opens from the noise settings its data packs replace (`set_sea_levels`),
/// and by each level's generator as it opens (`register_sea_level`).
static SEA_LEVELS: std::sync::LazyLock<RwLock<SeaLevels>> =
    std::sync::LazyLock::new(Default::default);

/// Replaces every registered sea level, as a world opens.
pub fn set_sea_levels(levels: Vec<(LevelKey, i32)>) {
    SEA_LEVELS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .set(levels);
}

/// Registers one level's sea level: its generator's, or the one a server sent
/// (`CommonPlayerSpawnInfo.seaLevel`).
pub fn register_sea_level(level: LevelKey, sea_level: i32) {
    SEA_LEVELS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .register(level, sea_level);
}

/// The sea level a mod's level was registered with, if it has one.
pub fn registered_sea_level(level: LevelKey) -> Option<i32> {
    SEA_LEVELS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .registered(level)
}

/// A level's sea level: the one its noise settings give (`registered_sea_level`), else the
/// built-in level's (`vanilla_sea_level`).
pub fn sea_level_of(level: LevelKey) -> i32 {
    SEA_LEVELS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .sea_level_of(level)
}

/// Game rules consulted by block behaviour (vanilla defaults).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameRules {
    pub water_source_conversion: bool,
    pub lava_source_conversion: bool,
    pub random_tick_speed: i32,
    pub block_drops: bool,
    pub mob_griefing: bool,
    pub max_snow_accumulation_height: i32,
    pub spawn_mobs: bool,
    pub spawn_monsters: bool,
    /// `fire_spread_radius_around_player`: -1 spreads everywhere.
    pub fire_spread_radius_around_player: i32,
    pub spread_vines: bool,
}
impl Default for GameRules {
    fn default() -> Self {
        Self {
            water_source_conversion: true,
            lava_source_conversion: false,
            random_tick_speed: 3,
            block_drops: true,
            mob_griefing: true,
            max_snow_accumulation_height: 1,
            spawn_mobs: true,
            spawn_monsters: true,
            fire_spread_radius_around_player: 128,
            spread_vines: true,
        }
    }
}

/// Entity filters for the entity-sensing blocks (pressure plates, tripwire).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityQuery {
    /// Any entity that does not ignore block triggers (wooden plates, tripwire).
    Everything,
    /// Living entities only (stone plates).
    Mobs,
    /// Minecarts only (detector rails).
    Minecart,
    /// Arrows only (`AbstractArrow`, thrown tridents included): the entities
    /// a wooden button senses.
    Arrows,
}

/// The UUID of a player excluded from a level event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelEventPlayer(pub u128);

/// A sound category selected at its level call site, independently of the event ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelSoundSource {
    Blocks,
    /// `BlockItem.place`: blocks source, excluding the player predicting the placement.
    BlockPlacement {
        except: Option<u32>,
    },
}

/// Side effects reported to the caller, in vanilla call order.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelEvent {
    /// `Level.levelEvent(type, pos, data)`, using vanilla's numeric event IDs
    /// (e.g. 2001 block destroyed with `data` = state ID, 1501 lava
    /// extinguished, 1009 fire extinguished, 1502 redstone torch burnout,
    /// 2009 dripping water/sponge, 1033/1034 ... per `LevelEvent.java`).
    LevelEvent {
        id: i32,
        pos: BlockPos,
        data: i32,
        source: Option<LevelEventPlayer>,
    },
    /// `Level.playSound` at a block position.
    Sound {
        pos: BlockPos,
        sound: Arc<str>,
        /// None keeps the caller's existing category inference.
        source: Option<LevelSoundSource>,
        volume: f32,
        pitch: f32,
    },
    /// A placed template's container whose data has a `LootTable`
    /// (`RandomizableContainer.tryLoadLootTable`): the caller keeps the table
    /// and rolls it, as for a container a command gives one.
    ContainerLootTable {
        pos: BlockPos,
        tag: sunrise_core::nbt::Tag,
    },
    /// A retiring creaking heart whose protector must be torn down.
    CreakingHeartRemoved {
        pos: BlockPos,
        creaking: (Option<u32>, [i32; 4]),
    },
    /// A shrieking sculk shrieker was removed with side effects.
    SculkShriekerRemoved {
        pos: BlockPos,
        old: BlockStateId,
        warning_level: i32,
    },
    /// `Block.dropResources(state, level, pos)`: the caller evaluates the
    /// block's loot table (no tool, no breaker) and pops the items.
    DropResources { pos: BlockPos, state: BlockStateId },
    /// `FallingBlockEntity.fall`: the block at `pos` was already replaced by its
    /// fluid's legacy block; the caller spawns and simulates a falling-block
    /// entity carrying `state` and calls [`Behaviours::falling_block_landed`]
    /// (or drops the item) when it lands.
    FallingBlock {
        pos: BlockPos,
        state: BlockStateId,
        /// Tip damage configured by `SpeleothemBlock.spawnFallingStalactite`.
        hurt_per_distance: Option<f32>,
    },
    /// A sapling reached stage 1 and tried to grow (`TreeGrower.growTree`).
    /// The caller runs the grower's configured feature and, on success,
    /// replaces the sapling (vanilla leaves the sapling on failure).
    GrowTree {
        pos: BlockPos,
        state: BlockStateId,
        grower: Arc<str>,
    },
    /// A configured feature placement request from a bonemealed or random-ticked
    /// block (huge mushrooms, fungi). The block was already removed when vanilla
    /// does so before placing; on failure the caller restores `state`.
    PlaceFeature {
        pos: BlockPos,
        state: BlockStateId,
        feature: Arc<str>,
    },
    /// `TntBlock.prime`: spawn primed TNT pushed along `rot` (radians, drawn
    /// from the level random by `new PrimedTnt`). The primed sound and game
    /// event follow as their own events; the caller removes the block.
    PrimeTnt { pos: BlockPos, rot: f64 },
    /// Block-entity or entity side effects the caller implements: `"dispense"`
    /// (dispenser/dropper/crafter scheduled tick), `"brushable"` (a suspicious
    /// block's scheduled tick: `checkReset`), `"hatch"` (frogspawn
    /// hatched into tadpoles; the block is already destroyed), `"portal_spawn"`
    /// (a nether portal won its zombified piglin roll; the caller checks
    /// `anyPlayerCloseEnoughForSpawning` and spawns below the portal),
    /// `"golem"` (a carved pumpkin was placed; the caller builds the golem
    /// its blocks complete).
    BlockEvent {
        pos: BlockPos,
        state: BlockStateId,
        kind: &'static str,
    },
    /// A queued block event that reached a block entity
    /// (`BaseEntityBlock.triggerEvent`): the client's copy runs
    /// `BlockEntity.triggerEvent(a, b)` (`ClientboundBlockEventPacket`), as
    /// for a bell's ring (event 1, the struck direction).
    BlockEntityEvent {
        pos: BlockPos,
        state: BlockStateId,
        a: i32,
        b: i32,
    },
    /// A player-side effect of [`Behaviours::use_without_item`].
    Player {
        pos: BlockPos,
        state: BlockStateId,
        effect: PlayerEffect,
    },
    /// `Level.gameEvent` (vibration system), by vanilla identifier, with the
    /// affected block state when the event carries one.
    GameEvent {
        pos: BlockPos,
        event: &'static str,
        state: Option<BlockStateId>,
    },
    /// `Level.gameEvent(event, at, context)` raised by a mod from the level's write host: the
    /// server posts it through the mod path, validating the source entity then.
    ContextualGameEvent {
        at: [f64; 3],
        event: &'static str,
        context: mod_api::GameEventContext,
    },
    /// A mod's `Block.pushEntitiesUp`, both states kept from the call: the cell may change again first.
    PushEntitiesUp {
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    },
}

/// What spreads from one block to another (`LevelAccess::allow_spread`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// A fluid flows into the block (`FlowingFluid.spreadTo`).
    Fluid,
    /// Fire spreads to the block or burns it (`FireBlock.tick`,
    /// `checkBurnOut`).
    Fire,
}

mod block_entity_neighbors;
pub use block_entity_neighbors::BlockEntityNeighbors;

/// The blocks a preview standing in for a level changed (a client's guess at a click), which a
/// placement or survival hook asked from inside it reads over that level.
pub type PreviewBlocks = HashMap<BlockPos, BlockStateId>;

/// `IBlockExtension.canSustainPlant`'s question: whether the soil `ground` at `ground_pos`
/// holds the plant `plant` on its `facing` side. `facing` is the soil's face the plant is
/// on: `Up` for a plant standing on it, the side of the log for a cocoa pod, `Down` for a
/// hanging mangrove propagule. `plant_pos` is where the plant itself is, which a chorus
/// plant's shape update, a crop's growth probes and a chorus flower's stalk probe don't pass
/// to the soil; only the engine's re-entry guard reads it.
// exhaustive: NeoForge's four inputs and the plant's position; a new one is a new question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoilQuery {
    pub plant: BlockStateId,
    pub plant_pos: BlockPos,
    pub ground: BlockStateId,
    pub ground_pos: BlockPos,
    pub facing: Direction,
}

/// The world as seen by block behaviour. Implemented by the game and tests.
pub trait LevelAccess: BlockEntityNeighbors {
    /// `Player.canEat(false)` at the cake bite, after item-specific interactions
    /// have passed. Defaults to the interacting player's vanilla hunger answer.
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        vanilla
    }

    /// `WorldBorder.isWithinBounds(BlockPos)` for block movement.
    fn within_world_border(&self, _pos: BlockPos) -> bool {
        true
    }

    /// Whether a hopper may pick up this dropped item stack. The default allows.
    fn allow_hopper_pickup_item(&self, _pos: BlockPos, _item: &str, _count: u32) -> bool {
        true
    }
    /// Whether `kind` may spread from `from` to `to`: a native mod may refuse
    /// (land claims), and the block at `to` stays as it is. Fire asks after
    /// its random draws, which a refusal doesn't change. The default allows.
    fn allow_spread(&self, _kind: Spread, _from: BlockPos, _to: BlockPos) -> bool {
        true
    }
    /// Whether the block has a part that can answer the liquid-container predicate.
    fn has_liquid_container_part(&self, _state: BlockStateId) -> bool {
        false
    }
    /// The block part's read-only liquid-container answer, if it provides one.
    fn can_place_liquid(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _fluid: FluidKind,
        _user: LiquidUser,
    ) -> Option<bool> {
        None
    }
    /// Whether a block has a placement part even without vanilla waterlogging.
    fn has_place_liquid_part(&self, _state: BlockStateId) -> bool {
        false
    }
    /// Replace the template's container write. Player bucket transactions call the
    /// part with their own journalled host before applying the planned write.
    fn place_liquid(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _fluid: FluidState,
    ) -> Option<bool> {
        None
    }
    /// NeoForge's `HasFluidInteraction.test` of the native interaction the engine registered as
    /// `handler`, for the liquid at `pos` against its neighbour `relative`. The default has none.
    fn fluid_interaction_test(
        &self,
        _handler: u32,
        _pos: BlockPos,
        _relative: BlockPos,
        _fluid: FluidState,
    ) -> bool {
        false
    }
    /// NeoForge's `FluidInteraction.interact` of that handler, which writes the level itself.
    fn fluid_interaction_interact(
        &mut self,
        _ticks: &mut Ticks,
        _handler: u32,
        _pos: BlockPos,
        _relative: BlockPos,
        _fluid: FluidState,
    ) {
    }
    /// Returns the state to place for a liquid conversion, or None to cancel.
    fn fluid_place_block(
        &self,
        _pos: BlockPos,
        _liquid_pos: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        Some(state)
    }
    /// Whether the fluid at `pos` may run its scheduled tick (`FlowingFluid.tick`): a native mod
    /// that simulates a fluid itself refuses, and the tick changes nothing and schedules nothing.
    /// The default allows.
    fn allow_fluid_tick(&self, _pos: BlockPos, _fluid: &'static str) -> bool {
        true
    }
    fn allow_fluid_level_change(
        &self,
        _pos: BlockPos,
        _fluid: &'static str,
        _from: i32,
        _to: i32,
    ) -> bool {
        true
    }
    /// Whether the fluid source at `pos` (`state`) counts towards making a new
    /// source beside it (NeoForge's `CreateFluidSourceEvent`). `vanilla` is
    /// the fluid's own rule (`water_source_conversion`, `lava_source_conversion`).
    fn create_fluid_source(&self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// What a mod's fluid does at `pos`, given what it registered (its `FluidPart`s).
    fn mod_fluid_rules(
        &self,
        _pos: BlockPos,
        _fluid: crate::fluid::ModFluid,
        registered: crate::fluid::ModFluidRules,
    ) -> crate::fluid::ModFluidRules {
        registered
    }
    /// Whether `fluid` (`water`, `lava` or a mod fluid's id) may flow from `from` one step toward
    /// `direction`, into `to`, where `FlowingFluid.canMaybePassThrough` is asked: the downward
    /// step of `spread`, `getSpread`'s side choice and every step of the slope search. Asked only
    /// after the game's own answer was true, so it can close a side and never open a wall; its
    /// answer is not cached. The default leaves the side open.
    #[allow(clippy::too_many_arguments)]
    fn fluid_passage(
        &self,
        _fluid: &'static str,
        _from: BlockPos,
        _from_state: BlockStateId,
        _direction: Direction,
        _to: BlockPos,
        _to_state: BlockStateId,
    ) -> bool {
        true
    }
    fn allow_block_ignite(&self, _pos: BlockPos, _cause: &'static str) -> bool {
        true
    }
    fn allow_block_burn(&self, _pos: BlockPos) -> bool {
        true
    }
    /// Select or cancel the feature a block is about to grow into; `None` when
    /// vanilla has none to place.
    fn block_grow_feature<'a>(
        &mut self,
        _pos: BlockPos,
        feature: Option<&'a str>,
    ) -> Option<std::borrow::Cow<'a, str>> {
        feature.map(std::borrow::Cow::Borrowed)
    }
    /// Whether a crop-like block grows on this random tick (NeoForge's
    /// `CommonHooks.canCropGrow`). `vanilla` is the game's own answer, its
    /// random roll already drawn.
    fn crop_grow_pre(&mut self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// A crop-like block grew (NeoForge's `CommonHooks.fireCropGrowPost`).
    fn crop_grow_post(&mut self, _pos: BlockPos, _original: BlockStateId) {}
    fn allow_leaves_decay(&self, _pos: BlockPos) -> bool {
        true
    }
    /// Session-only watered areas, checked before vanilla's farmland water scan.
    fn has_water_ticket(&self, _pos: BlockPos) -> bool {
        false
    }
    fn allow_moisture_change(&self, _pos: BlockPos, _from: i32, _to: i32) -> bool {
        true
    }
    fn observe_sponge_absorb(&self, _pos: BlockPos) {}
    fn allow_block_fade(&self, _pos: BlockPos, _from: BlockStateId, _to: BlockStateId) -> bool {
        true
    }
    fn allow_block_form(&self, _pos: BlockPos, _from: BlockStateId, _to: BlockStateId) -> bool {
        true
    }
    /// Returns the new note, or None to cancel tuning. `instrument` is the
    /// block's index in `data::INSTRUMENTS`.
    fn note_block_change(
        &self,
        _pos: BlockPos,
        _instrument: u8,
        _old: i32,
        new: i32,
    ) -> Option<i32> {
        Some(new)
    }
    /// `NoteBlock.playNote`: the note block at `pos` is about to play
    /// `instrument` (an index into `data::INSTRUMENTS`) at `note` (0 to 24).
    /// `by_player` is false for redstone, whose `playNote` has no player.
    /// The level may change either; false stops the note.
    fn note_block_play(
        &self,
        _pos: BlockPos,
        _by_player: bool,
        _instrument: &mut u8,
        _note: &mut i32,
    ) -> bool {
        true
    }
    /// `BaseFireBlock.onPlace` found the empty frame `shape` around the fire
    /// `state` at `pos`: whether the portal may fill it.
    fn allow_portal_spawn(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _shape: &PortalShape,
    ) -> bool {
        true
    }
    fn allow_bell_ring(&self, _pos: BlockPos) -> bool {
        true
    }
    /// The contextual placement event and base levels, if a block part changes them
    /// (`BlockItem.place`, asked with the placer or with no entity for a dispenser).
    fn override_place_sound(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _placer: Option<u32>,
    ) -> Option<data::BlockSound> {
        None
    }
    fn allow_cauldron_level_change(
        &self,
        _pos: BlockPos,
        _from: i32,
        _to: i32,
        _reason: &'static str,
    ) -> bool {
        true
    }
    /// Whether the piston at `piston` may push the blocks `push` one step
    /// `direction` and destroy `destroy` (`PistonBaseBlock.moveBlocks`, once
    /// the structure resolved; `extending` is the piston's move type).
    /// Refused, it moves nothing, as a structure that can't move. The default
    /// allows.
    fn allow_piston_move(
        &self,
        _piston: BlockPos,
        _direction: Direction,
        _extending: bool,
        _push: &[BlockPos],
        _destroy: &[BlockPos],
    ) -> bool {
        true
    }
    /// Observe the piston at `piston` having pushed the blocks `push` one step
    /// `direction` and destroyed `destroy`, at the end of
    /// `PistonBaseBlock.moveBlocks`, after the neighbour updates. The default
    /// does nothing.
    fn observe_piston_moved(
        &self,
        _piston: BlockPos,
        _direction: Direction,
        _extending: bool,
        _push: &[BlockPos],
        _destroy: &[BlockPos],
    ) {
    }
    /// NeoForge's `IBlockExtension.onDestroyedByPushReaction`: the piston move
    /// `piston_move_blocks` resolved destroys the block `state` at `pos`, the
    /// blocks moving `direction`, after it dropped its resources and before
    /// its cell becomes air; `fluid` is the fluid state the cell holds. `ticks`
    /// schedules the ticks the level's writes schedule; a write to a cell of
    /// the move is overwritten, as the pushed states were read before. The
    /// default does nothing.
    fn on_destroyed_by_push_reaction(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _fluid: FluidState,
    ) {
    }
    /// Observe a committed `Level.setBlock` state change and its applied flags, before side effects.
    fn observe_block_changed(
        &self,
        _pos: BlockPos,
        _old: BlockStateId,
        _new: BlockStateId,
        _flags: i32,
    ) {
    }
    /// NeoForge's `IBlockExtension.onBlockStateChange`: a `Level.setBlock` that held changed
    /// the block at `pos` from `old` to `new`, observed at the end of the write
    /// (`updatePOIOnBlockStateChange`), after the client update, the neighbour updates and the
    /// neighbours' shape updates. A write whose `on_place` replaced the block is not observed.
    fn observe_block_state_change(&self, _pos: BlockPos, _old: BlockStateId, _new: BlockStateId) {}
    /// Whether `observe_block_state_change` would hear a change from `old` to `new`; a write
    /// inside a running neighbour update queues its notice only when this is true. The
    /// default hears nothing.
    fn observes_block_state_change(&self, _old: BlockStateId, _new: BlockStateId) -> bool {
        false
    }
    /// NeoForge's `NeighborNotifyEvent`: the block at `pos` is about to tell
    /// its neighbours it changed (`ServerLevel.updateNeighborsAt`, or
    /// `updateNeighborsAtExceptFromFacing` with the side it skips). True
    /// cancels it: no neighbour hears. Must not alter the update queue.
    fn neighbor_notify(&self, _pos: BlockPos, _skipped: Option<Direction>) -> bool {
        false
    }
    /// Observe `BlockState.handleNeighborChanged` before the block handles it,
    /// with the level's `ticks`, as vanilla's `neighborChanged` gets the level
    /// itself: a diode schedules its tick there, and `RedstoneLampBlock` sets its
    /// own block. A write goes through `Behaviours::set_block` with these `ticks`,
    /// so its neighbour updates run next, before the rest of the current update
    /// (`CollectingNeighborUpdater`); the block's own handling then runs with the
    /// state it was called with, as code after a `setBlock` in `neighborChanged`
    /// does. The default does nothing.
    fn observe_neighbor_changed(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _changed: BlockId,
        _moved: bool,
    ) {
    }
    /// Observe `BlockBehaviour.onPlace` (from `LevelChunk.setBlockState`) before the
    /// block's own `onPlace` handling, with the level's `ticks`: a write goes through
    /// `Behaviours::set_block` with them, so its neighbour updates run as vanilla's do.
    /// `state` is the new state and `old` the one it replaced. The default does nothing.
    fn observe_on_place(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _old: BlockStateId,
        _moved: bool,
    ) {
    }
    /// `BlockState.randomTick` from `ServerLevel.tickChunk`, before the block
    /// handles it. The level may change the block (`Behaviours::set_block`
    /// with `ticks`); setting `handled` skips the block's own random tick. A
    /// level that changed the block without setting `handled` must put the
    /// block's state as it is now in `state`: the block's own random tick
    /// runs on it. The default does nothing.
    fn before_random_tick(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: &mut BlockStateId,
        _handled: &mut bool,
    ) {
    }
    /// Whether this phase can contain held mod ticks. False keeps the ordinary scheduler path.
    fn has_held_block_ticks(&self) -> bool {
        false
    }
    /// Hold a due block tick without running its body or changing its deadline/order.
    /// Used while the owner of a subscribed block behaviour is switched off.
    fn hold_block_tick(&self, _state: BlockStateId) -> bool {
        false
    }
    /// `BlockState.tick` from `ServerLevel.tickBlock` (a due scheduled tick
    /// whose block is still there), before the block handles it. The level
    /// may change the block (`Behaviours::set_block` with `ticks`); setting
    /// `handled` skips the block's own tick. A level that changed the block
    /// without setting `handled` must put the block's state as it is now in
    /// `state`: the block's own tick runs on it. The default does nothing.
    fn before_tick_block(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: &mut BlockStateId,
        _handled: &mut bool,
    ) {
    }
    /// `BonemealableBlock.isValidBonemealTarget` for the block `state` at
    /// `pos`, a block the port knows no `BonemealableBlock` for: a native mod
    /// answers it for its own blocks, and bone meal is then used up on one as
    /// vanilla uses it up (the caller fires the growth particles and consumes
    /// the meal). Asked on both sides, as vanilla asks it on both (a client
    /// predicts the use with it), so a mod that can only grow on a server says
    /// so with `is_client_side`. `Some(false)` refuses it, even a block whose
    /// template takes bone meal; `None` (the default) leaves the block its own
    /// `BonemealableBlock`, or none.
    fn is_valid_bonemeal_target(&self, _pos: BlockPos, _state: BlockStateId) -> Option<bool> {
        None
    }
    /// `BonemealableBlock.isBonemealSuccess` for the block `state` at `pos`,
    /// after `is_valid_bonemeal_target` said yes: whether it grows this time.
    /// Vanilla draws the level's random here, so a mod's draws through
    /// [`LevelAccess::random`] stay in vanilla's order. The default says no.
    fn is_bonemeal_success(&mut self, _pos: BlockPos, _state: BlockStateId) -> bool {
        false
    }
    /// `BonemealableBlock.performBonemeal` for the block `state` at `pos`:
    /// the growth itself, after `is_bonemeal_success` said yes. The meal is
    /// used up either way, as vanilla uses it up. `ticks` schedules the ticks
    /// the growth schedules, as `before_update_shape` hands them. `None` (the
    /// default) when no mod performs for this block; `Some` says whether one ran.
    fn perform_bonemeal(
        &mut self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
    ) -> Option<bool> {
        None
    }
    /// `Block.affectNeighborsAfterRemoval` of a mod's part for the block `state` that stood
    /// at `pos` (`moved`: pushed by a piston), after the block's own class ran: the updates it
    /// asks for go in `updates` in order, and the level runs them. It is inside the level's
    /// write, so it cannot write. The default asks for nothing.
    fn affect_neighbors_after_removal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _moved: bool,
        _updates: &mut Vec<NeighbourUpdate>,
    ) {
    }
    /// `BlockState.updateShape` for `state` at `pos` after its neighbour in
    /// `direction` became `neighbour`, before the block computes it. `state`
    /// may not be in the level yet (a piston landing it). A state put in
    /// `new` is the result, and the block's own `updateShape` doesn't run;
    /// the level may schedule ticks through `ticks`, as that would. The
    /// default does nothing.
    #[allow(clippy::too_many_arguments)]
    fn before_update_shape(
        &self,
        _ticks: &mut Ticks,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _neighbour_pos: BlockPos,
        _neighbour: BlockStateId,
        _new: &mut Option<BlockStateId>,
    ) {
    }
    /// `Block.getStateForPlacement(BlockPlaceContext)` for the block whose
    /// default state is `state`, before the block computes the state it is
    /// placed in: a native mod chooses it for its own blocks (a block that
    /// faces the player, sits on the clicked face, or comes waterlogged).
    /// `context` is vanilla's `BlockPlaceContext`, `fluid` the fluid in the
    /// position the block would go in. `answer` starts empty: `Some(Some(s))`
    /// selects the valid state `s`, which may be from another block. `Some(None)`
    /// refuses placement (vanilla's `null` return: the block goes nowhere and nothing
    /// is consumed), and `None` leaves the block's own `getStateForPlacement`
    /// to run. `ticks` is the simulation's own, which a signal read of the level needs
    /// (comparator outputs, moving pistons). `preview` is set when a preview standing in for
    /// this level asks (a client's guess at a click): the blocks it changed, which the hook's
    /// reads see over this level. The default does nothing.
    #[allow(clippy::option_option)]
    fn before_state_for_placement(
        &self,
        _ticks: &Ticks,
        _preview: Option<&PreviewBlocks>,
        _state: BlockStateId,
        _context: &PlacementContext,
        _fluid: FluidState,
        _answer: &mut Option<Option<BlockStateId>>,
    ) {
    }
    /// `BlockItem.mustSurvive`: None retains the item's vanilla requirement.
    fn must_survive(&self, _item: &str) -> Option<bool> {
        None
    }
    /// `BlockState.canSurvive(level, pos)` for `state` at `pos`, before the
    /// block answers it: placing it (`BlockItem.canPlace`), a plant's or an
    /// attached block's shape update, and every other rule that asks. `state`
    /// may not be in the level yet (it is being placed). An answer put in
    /// `survives` is the result, and the block's own rule doesn't run. `ticks` and `preview` are as for
    /// `before_state_for_placement`. Return true only if the disabled owner's
    /// rule should keep an existing block in place instead of running vanilla's rule.
    /// The default leaves the answer unset and returns false.
    fn before_can_survive(
        &self,
        _ticks: &Ticks,
        _preview: Option<&PreviewBlocks>,
        _pos: BlockPos,
        _state: BlockStateId,
        _survives: &mut Option<bool>,
    ) -> bool {
        false
    }
    /// A neighbour's `FenceGateBlock.isWall` answer. `None` keeps the walls tag.
    /// Asked on both logical sides; only the neighbour's state determines it.
    fn fence_gate_in_wall(&self, _state: BlockStateId) -> Option<bool> {
        None
    }
    /// `IBlockExtension.canSustainPlant` for `query`, before the plant's own rule
    /// reads its ground. An answer put in `sustains` is the result. `ticks` and
    /// `preview` are as for `before_state_for_placement`. Returns the same inert
    /// signal as `before_can_survive` (false by default).
    fn before_can_sustain_plant(
        &self,
        _ticks: &Ticks,
        _preview: Option<&PreviewBlocks>,
        _query: SoilQuery,
        _sustains: &mut Option<bool>,
    ) -> bool {
        false
    }
    /// Whether a part may answer `IBlockExtension.canSustainPlant`, read once per block
    /// operation before its first soil question: with none, `before_can_sustain_plant` is not
    /// called and the reads only the soil needs (a crop's own survival rule) are skipped. A
    /// level that answers `before_can_sustain_plant` must return true here. The default is
    /// false.
    fn asks_can_sustain_plant(&self) -> bool {
        false
    }
    /// Whether a part may answer `IBlockExtension.isFertile`: asked once per
    /// `CropBlock.getGrowthSpeed`, so with none the speed is vanilla's loop.
    /// The default is false.
    fn asks_is_fertile(&self) -> bool {
        false
    }
    /// `IBlockExtension.isFertile` for the soil `state` at `pos`, a block in
    /// `#grows_crops` under a crop: `fertile` starts at vanilla's answer
    /// (`moisture > 0`). The default does nothing.
    fn before_is_fertile(&self, _state: BlockStateId, _pos: BlockPos, _fertile: &mut bool) {}
    /// Whether a part may answer `IBlockExtension.canBeHydrated` for the
    /// farmland `state`: asked once before its scan, so with none the scan is
    /// vanilla's. The default is false.
    fn asks_can_be_hydrated(&self, _state: BlockStateId) -> bool {
        false
    }
    /// Whether the farmland's subscribed hydration rule belongs to its disabled owner.
    /// Asked only when a Part subscribes. If held, the random tick leaves the
    /// farmland alone unless a session water ticket or an earlier Part waters it.
    fn hold_farmland_hydration(&self, _state: BlockStateId) -> bool {
        false
    }
    /// `IBlockExtension.canBeHydrated` for the farmland `state` at `pos` and
    /// the non-empty `fluid` at `fluid_pos`: an answer put in `hydrates`
    /// decides, left `None` the `#water` rule does. The default does nothing.
    fn before_can_be_hydrated(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _fluid: FluidState,
        _fluid_pos: BlockPos,
        _hydrates: &mut Option<bool>,
    ) {
    }
    /// `VegetationBlock.mayPlaceOn(ground, level, groundPos)` for the plant
    /// `state`, before the plant answers it: the blocks a plant can stand on,
    /// which its `canSurvive` asks. An answer put in `may` is the result. `ticks`
    /// and `preview` are as for `before_state_for_placement`. Returns the same
    /// inert signal as `before_can_survive` (false by default).
    fn before_may_place_on(
        &self,
        _ticks: &Ticks,
        _preview: Option<&PreviewBlocks>,
        _state: BlockStateId,
        _ground: BlockStateId,
        _ground_pos: BlockPos,
        _may: &mut Option<bool>,
    ) -> bool {
        false
    }
    /// `Level.isClientSide`: this level is a client's copy (false on a
    /// server, a host or the test harness).
    fn is_client_side(&self) -> bool {
        false
    }
    /// `FireBlock`'s flammability table for `state` at `pos`, asked from its
    /// side `face` (the one facing the fire, or the air fire may take), before
    /// the table answers it: `(igniteOdds, burnOdds)`, as
    /// `FireBlock.setFlammable` sets them. Fire spread, burning out and where
    /// fire can stand read it; a waterlogged state never burns and isn't
    /// asked. An answer put in `odds` is the result, clamped to 0 to 100. The
    /// default does nothing.
    fn before_fire_odds(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
        _odds: &mut Option<(i32, i32)>,
    ) {
    }
    /// Whether the block `state` at `pos`, under a fire, keeps it burning
    /// (`FireBlock.tick`'s `DimensionType.infiniburn` check), before the
    /// dimension's tag answers it. An answer put in `source` is the result.
    /// The default does nothing.
    fn before_is_fire_source(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _source: &mut Option<bool>,
    ) {
    }
    /// `LavaFluid.isFlammable` for the block `state` at `pos`, asked from its
    /// side `face` (the one facing the air the fire would take), before the
    /// state's `IGNITED_BY_LAVA` flag answers it. An answer put in `ignites`
    /// is the result. The default does nothing.
    fn before_ignited_by_lava(
        &self,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
        _ignites: &mut Option<bool>,
    ) {
    }
    /// Fire burned the block `state` at `pos` from its side `face`, the one
    /// facing the fire (`FireBlock.checkBurnOut`), after the cell became fire
    /// or air and after a TNT-class block primed. `ticks` schedules the ticks
    /// the level's writes schedule. The default does nothing.
    fn on_caught_fire(
        &mut self,
        _ticks: &mut Ticks,
        _state: BlockStateId,
        _pos: BlockPos,
        _face: Direction,
    ) {
    }
    /// `CampfireBlock.isSmokeSource(state)` for the block under a campfire,
    /// before vanilla's rule (a hay bale) answers it: true makes the campfire
    /// a signal fire. An answer put in `smoke` is the result. The default
    /// does nothing.
    fn before_smoke_source(&self, _state: BlockStateId, _smoke: &mut Option<bool>) {}
    /// `getBlockState`. Unloaded or out-of-bounds positions read as air.
    fn block_state(&self, pos: BlockPos) -> BlockStateId;
    /// The six cardinal neighbour states around `pos` in `Direction::ALL` order
    /// (`Down`, `Up`, `North`, `South`, `West`, `East`).
    #[inline]
    fn cardinal_blocks(&self, pos: BlockPos) -> [BlockStateId; 6] {
        [
            self.block_state(BlockPos::new(pos.x, pos.y - 1, pos.z)),
            self.block_state(BlockPos::new(pos.x, pos.y + 1, pos.z)),
            self.block_state(BlockPos::new(pos.x, pos.y, pos.z - 1)),
            self.block_state(BlockPos::new(pos.x, pos.y, pos.z + 1)),
            self.block_state(BlockPos::new(pos.x - 1, pos.y, pos.z)),
            self.block_state(BlockPos::new(pos.x + 1, pos.y, pos.z)),
        ]
    }
    /// Storage write (`LevelChunkSection.setBlockState`). Returns the previous
    /// state, or None when nothing could be stored (unloaded chunk).
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId>;
    /// Notify clients of a completed block write, when `UPDATE_CLIENTS` is set.
    fn send_block_updated(&mut self, _pos: BlockPos) {}
    fn is_loaded(&self, pos: BlockPos) -> bool;
    /// Inclusive minimum and exclusive maximum build height.
    fn min_y(&self) -> i32 {
        -64
    }
    fn max_y(&self) -> i32 {
        320
    }
    /// `getHeight(WORLD_SURFACE, x, z)`: one above the column's highest
    /// block that isn't air. Only air lies above it, so scans for the other
    /// heightmaps start there. The default, `max_y`, scans the whole column.
    fn world_surface(&self, _x: i32, _z: i32) -> i32 {
        self.max_y()
    }
    /// Whether the world's enabled features contain `minecraft:redstone_experiments`.
    fn redstone_experiments(&self) -> bool {
        false
    }
    /// Vanilla `level.random` (a `LegacyRandomSource`).
    fn random(&mut self) -> &mut LevelRandom;
    fn game_time(&self) -> i64;
    fn block_light(&self, _pos: BlockPos) -> i32 {
        0
    }
    fn sky_light(&self, _pos: BlockPos) -> i32 {
        15
    }
    /// `Level.getSkyDarken` (0 at noon, up to 11 at night).
    fn sky_darken(&self) -> i32 {
        0
    }
    /// `EnvironmentAttributes.SUN_ANGLE` at `pos`, in degrees (0 at noon).
    fn sun_angle(&self, _pos: BlockPos) -> f32 {
        0.0
    }
    fn is_raining(&self) -> bool {
        false
    }
    fn is_thundering(&self) -> bool {
        false
    }
    fn is_raining_at(&self, _pos: BlockPos) -> bool {
        false
    }
    fn dimension(&self) -> Dimension {
        Dimension::Overworld
    }
    /// The level's key.
    fn level_key(&self) -> LevelKey {
        self.dimension().key()
    }
    /// The level's sea level (`Level.getSeaLevel`): a mod level's own, from its noise settings,
    /// else the built-in level's.
    fn sea_level(&self) -> i32 {
        sea_level_of(self.level_key())
    }
    /// `DimensionType.infiniburn` resolved once for this level; None lets the fire tick resolve the tag from the bundle.
    fn infiniburn(&self) -> Option<&data::BlockSet> {
        None
    }
    /// The blocks of `sunrise:golem_heads`, resolved once for this level with the mods' and data packs'
    /// members; None is an empty tag, so only `CarvedPumpkinBlock`'s own class completes a golem on place.
    fn golem_heads(&self) -> Option<&data::BlockSet> {
        None
    }
    /// The level's dimension type.
    fn dimension_type(&self) -> &DimensionFacts {
        DimensionFacts::of_level(self.level_key())
    }
    fn game_rules(&self) -> GameRules {
        GameRules::default()
    }
    /// `Difficulty.getId()` (peaceful 0 .. hard 3).
    fn difficulty(&self) -> i32 {
        2
    }
    /// `ServerLevel.canSpreadFireAround` (fire-spread radius around players).
    fn can_spread_fire_around(&self, _pos: BlockPos) -> bool {
        true
    }
    /// The `INCREASED_FIRE_BURNOUT` environment attribute at `pos` (a biome
    /// attribute).
    fn increased_fire_burnout(&self, _pos: BlockPos) -> bool {
        false
    }
    /// `Level.isUnobstructed(state, pos, context)`: whether the state's
    /// collision shape at `pos` would intersect an entity.
    fn is_unobstructed(&self, _pos: BlockPos, _state: BlockStateId) -> bool {
        true
    }
    /// Comparator input from a block entity (`getAnalogOutputSignal` of
    /// containers, jukeboxes, lecterns, ...). State-only sources (cake,
    /// composter, cauldrons, beehives, ...) are evaluated by the library.
    fn block_entity_analog_signal(
        &mut self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
    ) -> i32 {
        0
    }
    /// `ItemFrame.getAnalogOutput` of the one item frame in the block at
    /// `pos` that faces `facing` (`ComparatorBlock.getItemFrame`), or None when
    /// there is not exactly one.
    fn item_frame_analog_output(&self, _pos: BlockPos, _facing: Direction) -> Option<i32> {
        None
    }
    /// `ContainerOpenersCounter.getEntitiesWithContainerOpen` is not empty for
    /// the container at `pos`: someone has it open (a double chest's menu
    /// counts for both halves; a copper golem's open chest too).
    fn container_open(&self, _pos: BlockPos) -> bool {
        false
    }
    /// `ContainerOpenersCounter.recheckOpenCount` for the chest or ender chest
    /// block entity at `pos`: recounts its openers and returns the previous
    /// and new counts (the caller plays open/close effects when they change),
    /// or None when there is no such block entity.
    fn recheck_container_openers(&mut self, _pos: BlockPos) -> Option<(i32, i32)> {
        None
    }
    /// `CommandBlockEntity.setPowered` for the command block entity at `pos`:
    /// stores `powered` and returns the previous flag and `isAutomatic`, or
    /// None when there is no command block entity.
    fn set_command_block_powered(
        &mut self,
        _pos: BlockPos,
        _powered: bool,
    ) -> Option<(bool, bool)> {
        None
    }
    /// `PotentSulfurBlockEntity.resetCountdown` for the potent sulfur block
    /// entity at `pos` (`PotentSulfurBlock.validBlockState`).
    fn reset_potent_sulfur_countdown(&mut self, _pos: BlockPos) {}
    /// `BlockState.isSignalSource` once the library answered `vanilla`: the
    /// answer to use. The default keeps it.
    fn adjust_signal_source(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// Whether a signal query needs the weak-power block hook.
    fn has_weak_power_hook(&self) -> bool {
        false
    }
    /// Whether a block's signal can come from a mod part
    /// (`BlockSignal` or `IsSignalSource`) rather than from its state alone.
    /// Such a part can read the wire's own state, so a wire's neighbour signal
    /// is not fixed while a run is propagating and must not be cached across
    /// it. The default is vanilla-only.
    fn has_signal_hook(&self) -> bool {
        false
    }
    /// Override `SignalGetter.getSignal`'s conductor check for a block.
    fn adjust_should_check_weak_power(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `PistonStructureResolver`'s slime test (`IBlockExtension.isSlimeBlock`) of `state`
    /// once vanilla answered `vanilla` (a slime block): the answer to use. The default keeps it.
    fn adjust_is_slime_block(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `PistonStructureResolver.isSticky` (`IBlockExtension.isStickyBlock`) of `state` once
    /// vanilla answered `vanilla` (a slime or honey block): the answer to use. The default
    /// keeps it.
    fn adjust_is_sticky_block(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `IBlockExtension.canStickTo`: whether `state` sticks to the `other` beside it once the
    /// library answered `vanilla`: the answer to use. The default keeps it.
    fn adjust_can_stick_to(
        &self,
        _state: BlockStateId,
        _other: BlockStateId,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Whether the rail queries below need the level hooks.
    fn has_rail_hook(&self) -> bool {
        false
    }
    /// `IBaseRailBlockExtension.getRailDirection` of the rail `state` at `pos`, with no cart, once
    /// the library read `vanilla` from its `shape`: the track it lays. The default keeps it.
    fn adjust_rail_direction(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        vanilla: RailShape,
    ) -> RailShape {
        vanilla
    }
    /// `IBaseRailBlockExtension.canMakeSlopes` of the rail `state` at `pos` once the library
    /// answered `vanilla`: whether it may climb toward a raised rail. The default keeps it.
    fn adjust_rail_can_make_slopes(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `IBaseRailBlockExtension.isFlexibleRail` of the rail `state` at `pos` once the library
    /// answered `vanilla`: whether it may curve. The default keeps it.
    fn adjust_rail_flexible(&self, _pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `IBaseRailBlockExtension.isValidRailShape` of the rail `state` for `shape`, about to be
    /// written, once the library answered `vanilla`. The default keeps it.
    fn adjust_rail_valid_shape(
        &self,
        _state: BlockStateId,
        _shape: RailShape,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Whether redstone wire connection queries need the level hook.
    fn has_redstone_wire_connection_hook(&self) -> bool {
        false
    }
    /// `BlockBehaviour.shouldRedstoneWireConnectTo` once the library answered
    /// `vanilla` for the block `state` at `pos`, `direction` pointing from the
    /// wire toward its neighbour (None for a block above or below):
    /// whether redstone wire connects. The default keeps it.
    fn adjust_should_redstone_wire_connect_to(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// Replacement for `Level.removeBlock`; the default keeps the fluid block.
    fn adjust_remove_block(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _moved_by_piston: bool,
        vanilla: BlockStateId,
    ) -> BlockStateId {
        vanilla
    }
    /// Whether connection queries (fences, walls, bars and panes) need the level hooks:
    /// [`Self::adjust_can_be_connected_to`] or [`Self::adjust_connects_to`].
    fn has_connection_hook(&self) -> bool {
        false
    }
    /// NeoForge's `IBlockExtension.canBeConnectedTo`: once the `kind` rule
    /// answered `vanilla` for a fence, wall, or bars or pane beside the block
    /// `state` at `pos`, whether that block lets the `connector` state connect
    /// to it, `direction` pointing from the block toward the connector and
    /// `face_solid` whether the block's face toward it is sturdy. Asked before
    /// [`Self::adjust_connects_to`], which starts from this answer and has the
    /// last word. The default keeps it.
    fn adjust_can_be_connected_to(
        &self,
        _kind: ConnectionKind,
        _pos: BlockPos,
        _state: BlockStateId,
        _connector: BlockStateId,
        _direction: Direction,
        _face_solid: bool,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// The `kind` rule's connection once the library and then the neighbour
    /// ([`Self::adjust_can_be_connected_to`]) answered `vanilla` for the block
    /// `state` at `pos` and the `neighbour` state beside it, `direction`
    /// pointing from the block toward it and `face_solid` its face's
    /// sturdiness: whether the block connects that side. The default keeps it.
    fn adjust_connects_to(
        &self,
        _kind: ConnectionKind,
        _pos: BlockPos,
        _state: BlockStateId,
        _neighbour: BlockStateId,
        _direction: Direction,
        _face_solid: bool,
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `BlockState.hasAnalogOutputSignal` once the library answered `vanilla`:
    /// whether comparators read the block. The default keeps it.
    fn adjust_has_analog_output(&self, _state: BlockStateId, vanilla: bool) -> bool {
        vanilla
    }
    /// `BlockState.getAnalogOutputSignal(level, pos, direction)` once the
    /// library answered `vanilla`, `direction` pointing from the block to the
    /// comparator reading it: the output to use. The default keeps it.
    fn adjust_analog_output(
        &mut self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        vanilla: i32,
    ) -> i32 {
        vanilla
    }
    /// `BlockState.getSignal` (or `getDirectSignal` when `direct`) once the
    /// library answered `vanilla`: the signal to use. The default keeps it.
    fn adjust_signal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        _direct: bool,
        vanilla: i32,
    ) -> i32 {
        vanilla
    }
    /// Weak/strong signal of a block-entity-driven source (trapped chest
    /// openers); other sources are evaluated by the library.
    fn block_entity_signal(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
    ) -> i32 {
        0
    }
    /// Biome answers for a precipitation tick at the column of `pos` (see
    /// [`Precipitation`]); None skips snow/ice formation and cauldron filling.
    fn precipitation(&self, _pos: BlockPos) -> Option<Precipitation> {
        None
    }
    /// Count of entities intersecting `area` that trigger pressure plates or
    /// tripwires under `query`.
    fn count_entities(&self, _area: Aabb, _query: EntityQuery) -> usize {
        0
    }
    /// `ServerLevel.shouldTickBlocksAt`: ticket range, independent of chunk ticking readiness.
    fn should_tick_blocks_at(&self, _chunk: ChunkPos) -> bool {
        true
    }
    /// `ServerLevel.isPositionTickingWithEntitiesLoaded` for scheduled ticks.
    fn is_ticking_chunk(&self, _chunk: ChunkPos) -> bool {
        true
    }
    fn emit(&mut self, _event: LevelEvent) {}
    /// `LevelChunk.setBlockState` replaced a block that had a block entity by
    /// another block: run `BlockEntity.preRemoveSideEffects` when
    /// `side_effects` (containers spill their contents, a jukebox pops its
    /// record, a lectern its book...) and remove the block entity. Called
    /// after the storage write, before `affectNeighborsAfterRemoval`. Returns
    /// how many times the side effects called `updateNeighborsAt(pos, block)`
    /// (a jukebox whose song changed), which the caller then runs.
    fn remove_block_entity(
        &mut self,
        _pos: BlockPos,
        _old: BlockStateId,
        _side_effects: bool,
    ) -> u8 {
        0
    }
    /// Ensure a new block's optional entity after its onPlace completed, as
    /// LevelChunk.setBlockState does. The actual state is supplied; an existing
    /// valid same-block instance must survive. Defaults to no additional factory.
    fn ensure_block_entity(&mut self, _pos: BlockPos, _state: BlockStateId) {}
    /// EntityBlock class identity, independent of whether this particular
    /// state's factory creates an instance (e.g. an empty machine cage).
    fn has_native_block_entity(&self, _state: BlockStateId) -> bool {
        false
    }
    /// Whether a block entity a mod made lives at `pos` (`native_block_entity`),
    /// whatever its block's template: it is removed with its block, as for a
    /// template that has one, and a piston moves it only when the block's
    /// part answers `Some(true)` ([`Self::adjust_piston_carries_block_entity`]).
    fn has_mod_block_entity(&self, _pos: BlockPos) -> bool {
        false
    }
    /// The `piston_carries_block_entity` hook (Sunrise's own) for the block
    /// `state` at `pos`, asked at the last step of `PistonBaseBlock.isPushable`, for a block that got
    /// past its push reaction: `Some(false)` keeps it in place, `Some(true)`
    /// lets a piston move it with its block entity, and `None` keeps
    /// vanilla's rule (a block with a block entity does not move). The default
    /// answers `None`.
    fn adjust_piston_carries_block_entity(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
    ) -> Option<bool> {
        None
    }
    /// Take the block entity at `from` out of the level with its
    /// attachments, running none of its removal side effects, for the moving
    /// piston `PistonBaseBlock.moveBlocks` puts at `to`, which holds it until
    /// its block lands. Levels without block entities do nothing.
    fn carry_block_entity(&mut self, _from: BlockPos, _to: BlockPos) {}
    /// Install the block entity the moving piston at `pos` carried there, as
    /// a new block entity of that position. False when it carried none.
    fn land_block_entity(&mut self, _pos: BlockPos) -> bool {
        false
    }
    /// Drop the block entity the moving piston at `pos` carried, without
    /// installing it: a client's copy, once the server's block replaced it.
    fn discard_carried_block_entity(&mut self, _pos: BlockPos) {}
    /// `ShulkerBoxBlockEntity.isClosed` at `pos`: whether the box's lid is
    /// still shut. None when no shulker box block entity lives there, or the
    /// level keeps none: vanilla then reads the box as closed, a full cube.
    fn shulker_is_closed(&self, _pos: BlockPos) -> Option<bool> {
        None
    }
    /// The collision shape the block entity at `pos` published for its block
    /// (`shapes_from_block_entity`), by one lookup, when `state` is of a block that may
    /// publish and its block entity holds one. None otherwise, and for a level that keeps no
    /// block entities: support then comes from the state's declared shape.
    fn published_collision_shape(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
    ) -> Option<sunrise_core::geometry::VoxelShape> {
        None
    }
    /// Load saved block-entity data into the block entity of the block just
    /// placed at `pos` (`BlockEntity.loadWithComponents`): a bee nest a grown
    /// tree placed gets its bees. Levels without block entities drop it.
    fn load_block_entity(&mut self, _pos: BlockPos, _nbt: sunrise_core::nbt::Compound) {}
    /// Ensure a template-placed block with no NBT gets its default block entity.
    fn ensure_default_block_entity(&mut self, _pos: BlockPos) {}
    fn create_feature_spawner(&mut self, _pos: BlockPos, _nbt: sunrise_core::nbt::Compound) {}
    /// Biome identifier at `pos` (`minecraft:plains`), for features placed by
    /// block behaviour (bone meal flowers). None when unknown.
    fn biome_name(&self, _pos: BlockPos) -> Option<&str> {
        None
    }
    /// World seed (`WorldGenLevel.getSeed`) for seed-derived feature noise.
    fn world_seed(&self) -> i64 {
        0
    }
    /// `Level.getDayTime` (the overworld clock driving the day timeline's
    /// environment attributes, e.g. eyeblossoms opening at night).
    fn day_time(&self) -> i64 {
        6000
    }
}

/// Raw brightness as `Level.getRawBrightness(pos, skyDarken)`.
pub fn raw_brightness<L: LevelAccess + ?Sized>(level: &L, pos: BlockPos, sky_darken: i32) -> i32 {
    (level.sky_light(pos) - sky_darken).max(level.block_light(pos))
}

/// Access only the gameplay fields needed by level behaviour tables.
/// Both the JSON fallback and the client's typed decoder implement this.
pub trait GameplayStateSource {
    fn flag(&self, name: &str) -> bool;
    fn unsigned(&self, name: &str) -> u64;
    fn number(&self, name: &str) -> f64;
    fn text(&self, name: &str) -> &str;
    /// The state's placement sound. Raw JSON resolves its event at load; the
    /// typed gameplay projection already holds the resolved event.
    fn placement_sound(
        &self,
        resolve: &mut dyn FnMut(&str) -> std::io::Result<mod_api::SoundEventKey>,
    ) -> std::io::Result<data::BlockSound>;
}

/// Immutable vanilla block-behaviour tables. Build once with [`Behaviours::load`].
pub struct Behaviours {
    pub table: StateTable,
    pub props: Props,
    pub named: Named,
    pub tags: Tags,
    pub item_axes: Arc<FxHashSet<String>>,            // LOOKUP
    all_tags: FxHashMap<String, Arc<data::BlockSet>>, // LOOKUP
    facts: Vec<StateFacts>,
    shapes: Vec<VoxelShape>,
    shape_info: Vec<data::ShapeInfo>,
    pub fluid_tags: data::FluidTags,
    fluid_definitions: HashMap<String, crate::fluid_definitions::FluidDefinition>,
    blocks: Vec<BlockData>,
    items: FxHashMap<String, ItemBinding>,          // LOOKUP
    potted_by_content: FxHashMap<BlockId, BlockId>, // LOOKUP
    liquid_blocks: FluidBlockBindings,
    /// Uncached (position- or block-entity-dependent) collision shapes.
    dynamic: FxHashMap<BlockStateId, crate::dynamic_support::DynamicSupport>, // LOOKUP
    occlusion_cache: RwLock<FxHashMap<(i32, i32, u8), bool>>, // LOOKUP
    growth: growth::Growth,
    /// The open world's NeoForge block data maps.
    block_maps: block_maps::Slot,
    /// The open world's fluid interactions: vanilla's two lava rules and the mods' entries.
    fluid_interactions: fluid_interactions::Slot,
}

impl Behaviours {
    /// Registered fluid state definitions from the prepared behavior data.
    pub fn fluid_definitions(&self) -> &HashMap<String, crate::fluid_definitions::FluidDefinition> {
        &self.fluid_definitions
    }

    /// Load from a prepared client resource directory (`.local/sunrise-client/<version>`).
    pub fn load(registry: &BlockRegistry, resources_dir: &Path) -> io::Result<Self> {
        data::load(registry, resources_dir)
    }
    /// Reuse the client's typed gameplay projection while it is borrowed from the JSON bytes.
    pub fn load_with_gameplay<G: GameplayStateSource>(
        registry: &BlockRegistry,
        resources_dir: &Path,
        behaviour: &serde_json::Value,
        gameplay: &[G],
    ) -> io::Result<Self> {
        data::load_with_gameplay(registry, resources_dir, behaviour, gameplay)
    }

    pub fn load_with_behaviour_json(
        registry: &BlockRegistry,
        resources_dir: &Path,
        behaviour: &serde_json::Value,
    ) -> io::Result<Self> {
        data::load_with_behaviour_json(registry, resources_dir, behaviour)
    }

    /// Keep snapshots of the resolved tables and the block-state registry in
    /// `dir` (a game folder's `.sunrise-cache`), so later launches of the same
    /// build restore them instead of resolving the resources again. Without
    /// it, [`Self::load`] and `data::load_registry` never cache.
    pub fn set_cache_dir(dir: std::path::PathBuf) {
        data::set_cache_dir(dir);
    }
    pub fn facts(&self, state: BlockStateId) -> &StateFacts {
        &self.facts[state.0 as usize]
    }
    pub fn block_data(&self, block: BlockId) -> &BlockData {
        &self.blocks[block.0 as usize]
    }
    pub fn data(&self, state: BlockStateId) -> &BlockData {
        self.block_data(self.table.block(state))
    }
    /// The four physical properties (`Solid`, `Replaceable`, `Liquid`, `SolidRender`) in
    /// `BlockProperty` order, bound from the loaded behaviour tables.
    pub fn bound_physical_properties(&self) -> [crate::block_properties::BoundBlockProperty; 4] {
        use crate::block_properties::{BlockProperty, BoundBlockProperty};
        let states: Arc<[u8]> = self
            .facts
            .iter()
            .map(|fact| {
                let mut mask = 0u8;
                if fact.flags & data::state_flags::SOLID != 0 {
                    mask |= 1;
                }
                if fact.flags & data::state_flags::REPLACEABLE != 0 {
                    mask |= 2;
                }
                if fact.flags & data::state_flags::LIQUID != 0 {
                    mask |= 4;
                }
                if fact.flags & data::state_flags::SOLID_RENDER != 0 {
                    mask |= 8;
                }
                mask
            })
            .collect();
        [
            BoundBlockProperty::from_flags(states.clone(), BlockProperty::Solid),
            BoundBlockProperty::from_flags(states.clone(), BlockProperty::Replaceable),
            BoundBlockProperty::from_flags(states.clone(), BlockProperty::Liquid),
            BoundBlockProperty::from_flags(states, BlockProperty::SolidRender),
        ]
    }
    pub fn block(&self, state: BlockStateId) -> BlockId {
        self.table.block(state)
    }
    pub fn item_binding(&self, item: &str) -> Option<&ItemBinding> {
        self.items.get(item)
    }
    /// FlowerPotBlock.POTTED_BY_CONTENT: the potted flower pot block that
    /// holds plant, if any.
    pub fn potted_block(&self, plant: BlockId) -> Option<BlockId> {
        self.potted_by_content.get(&plant).copied()
    }
    pub fn tag(&self, name: &str) -> Option<&data::BlockSet> {
        self.all_tags.get(name).map(|s| &**s)
    }
    pub fn fluid(&self, state: BlockStateId) -> FluidState {
        self.facts(state).fluid
    }
    /// `FluidState.createLegacyBlock`.
    pub fn legacy_block(&self, fluid: FluidState) -> BlockStateId {
        self.liquid_blocks.block(fluid)
    }
    /// Cached collision shape (`getCollisionShape(level, pos)` for states whose
    /// shape does not depend on the world); None for dynamic shapes.
    pub fn collision_shape(&self, state: BlockStateId) -> Option<&VoxelShape> {
        let index = self.facts(state).shape;
        (index >= 0).then(|| &self.shapes[index as usize])
    }
    /// Precomputed shape queries; dynamic shapes read as empty.
    pub fn shape_info(&self, state: BlockStateId) -> data::ShapeInfo {
        let index = self.facts(state).shape;
        if index < 0 {
            data::ShapeInfo::default()
        } else {
            self.shape_info[index as usize]
        }
    }
    pub(crate) fn has_flag(&self, state: BlockStateId, flag: u32) -> bool {
        self.facts(state).flags & flag != 0
    }
    pub fn is_air(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::AIR)
    }
    pub fn is_solid(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::SOLID)
    }
    /// `BlockState.isRedstoneConductor(level, pos)`: the exported answer, which does not read the
    /// position.
    pub fn is_redstone_conductor(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::CONDUCTOR)
    }
    /// Vanilla conductor predicate for a state alone; explicit overrides win over shulker-box and empty-level checks.
    pub fn state_redstone_conductor(&self, state: BlockStateId) -> Option<bool> {
        if let Some(declared) = self.data(state).declared_redstone_conductor {
            return Some(declared);
        }
        if self.data(state).is(classes::Class::ShulkerBox)
            || self.has_flag(state, data::state_flags::CONDUCTOR_ERROR)
        {
            return None;
        }
        Some(self.is_redstone_conductor(state))
    }
    pub fn is_replaceable(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::REPLACEABLE)
    }
    pub fn is_randomly_ticking(&self, state: BlockStateId) -> bool {
        self.has_flag(state, data::state_flags::RANDOM_TICKS)
    }
    /// Whether the exported vanilla support cache can answer for this state.
    pub fn has_cached_support(&self, state: BlockStateId) -> bool {
        !self.data(state).dynamic_shape && self.facts(state).sturdy & (1 << 30) == 0
    }
    /// `isFaceSturdy(level, pos, direction, FULL)` from the empty-level cache.
    pub fn is_face_sturdy(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << direction as u32) != 0
    }
    pub fn is_face_sturdy_center(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << (6 + direction as u32)) != 0
    }
    pub fn is_face_sturdy_rigid(&self, state: BlockStateId, direction: Direction) -> bool {
        self.facts(state).sturdy & (1 << (12 + direction as u32)) != 0
    }
    /// Tick type ID of a fluid for [`Ticks::schedule_fluid`].
    pub fn fluid_kind(&self, state: BlockStateId) -> FluidKind {
        self.fluid(state).kind()
    }
}

/// Level mutation entry points (all keep vanilla update semantics).
impl Behaviours {
    /// `Level.setBlock(pos, state, flags)` with vanilla's update limit (512).
    /// Returns false when nothing was written (unloaded, out of bounds, or
    /// the state was already present).
    pub fn set_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        self.sim(level, ticks).set_block(pos, state, flags)
    }
    /// Store a block and pause before removal. A server host uses this boundary to
    /// run `preRemoveSideEffects` with the item-entity join API still available.
    pub fn begin_block_write<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        flags: i32,
    ) -> Option<BlockWrite> {
        self.sim(level, ticks).begin_block_write(pos, state, flags)
    }

    /// Finish the paused write. If the host ran block-entity removal, pass its number of
    /// jukebox neighbor updates; otherwise the ordinary removal runs here. `ensure_entity`
    /// runs at the end of `LevelChunk.setBlockState`, after `onPlace`, before notifications.
    pub fn finish_block_write<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        write: BlockWrite,
        removal_updates: Option<u8>,
        ensure_entity: impl FnOnce(&mut L, BlockPos, BlockStateId),
    ) -> bool {
        self.sim(level, ticks).finish_block_write(
            write,
            removal_updates,
            flags::UPDATE_LIMIT,
            ensure_entity,
        )
    }
    /// `CopperChestBlock.getFromCopperBlock(copperBlock, facing, level, pos)`.
    pub fn copper_chest_from_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        copper: BlockStateId,
        facing: Direction,
        pos: BlockPos,
    ) -> Option<BlockStateId> {
        self.sim(level, ticks)
            .copper_chest_from_block(copper, facing, pos)
    }
    /// `Level.removeBlock(pos, movedByPiston)`: replace with the fluid's block.
    pub fn remove_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        moved_by_piston: bool,
    ) -> bool {
        self.sim(level, ticks).remove_block(pos, moved_by_piston)
    }
    /// `Block.spawnDestroyParticles`: fire has no event and straw beds use their own.
    pub fn destroy_particle_event(&self, state: BlockStateId) -> Option<i32> {
        let data = self.data(state);
        if data.is(classes::Class::StrawBed) {
            Some(2014)
        } else if data.is(classes::Class::BaseFire)
            || data.is(classes::Class::Fire)
            || data.is(classes::Class::SoulFire)
        {
            None
        } else {
            Some(2001)
        }
    }
    /// `Level.destroyBlock(pos, dropResources)`: destroy particles (2001),
    /// optional drops, and replacement by the block's fluid.
    pub fn destroy_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        drop: bool,
    ) -> bool {
        self.sim(level, ticks)
            .destroy_block(pos, drop, flags::UPDATE_LIMIT)
    }
    /// `Block.dropResources(state, level, pos)`: the loot of `state` at `pos`, with what the
    /// block entity there copies into it, as `destroy_block` drops it (nothing under
    /// `doTileDrops` false), without touching the block.
    pub fn drop_resources<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks).drop_resources(state, pos);
    }
    /// A player breaking a block (`playerWillDestroy` + `Level.destroyBlock`
    /// without drops; the caller handles the player's loot/tool). Double
    /// blocks (doors, tall plants, beds) remove their other half as vanilla.
    pub fn player_destroy_block<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        creative: bool,
        correct_tool: bool,
        source: Option<LevelEventPlayer>,
    ) -> bool {
        self.sim(level, ticks)
            .player_destroy(pos, creative, correct_tool, source)
    }
    /// `IceBlock.playerDestroy` after the drops: mined ice melts into water
    /// unless the tool prevents ice melting (silk touch). `destroyed` is the
    /// state that was broken.
    pub fn ice_destroyed_by_player<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        destroyed: BlockStateId,
        prevents_melting: bool,
    ) {
        self.sim(level, ticks)
            .ice_destroyed_by_player(pos, destroyed, prevents_melting);
    }
    /// `TurtleEggBlock.playerDestroy` after the drops: a mined stack of eggs
    /// loses one egg and the rest stay. `destroyed` is the state that was broken.
    pub fn turtle_egg_destroyed_by_player<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        destroyed: BlockStateId,
    ) {
        self.sim(level, ticks)
            .turtle_egg_destroyed_by_player(pos, destroyed);
    }
    /// `BaseFireBlock.getState(level, pos)`: soul fire on its base blocks,
    /// otherwise fire shaped by its neighbours.
    pub fn fire_state_for<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> BlockStateId {
        self.sim(level, ticks).fire_state_for(pos)
    }
    /// `BaseFireBlock.canBePlacedAt(level, pos, forwardDirection)`.
    pub fn fire_can_be_placed_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        forward: sunrise_core::geometry::Direction,
    ) -> bool {
        self.sim(level, ticks).fire_can_be_placed_at(pos, forward)
    }
    /// `PortalShape.findAnyShape`: the frame rectangle around `pos` on one
    /// axis, valid or not.
    pub fn portal_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        x_axis: bool,
    ) -> portal::PortalShape {
        self.sim(level, ticks).find_portal_shape(pos, x_axis)
    }
    /// `PortalShape.findEmptyPortalShape`: a valid frame with no portal block,
    /// trying the preferred axis first.
    pub fn empty_portal_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        x_axis: bool,
    ) -> Option<portal::PortalShape> {
        self.sim(level, ticks).find_empty_portal_shape(pos, x_axis)
    }
    /// `PortalShape.createPortalBlocks`: fill the frame with portal blocks.
    pub fn create_portal_blocks<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        shape: &portal::PortalShape,
    ) {
        self.sim(level, ticks).create_portal_blocks(shape);
    }
    /// `BlockState.canSurvive(level, pos)`.
    pub fn can_survive<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) -> bool {
        self.sim(level, ticks).can_survive(state, pos)
    }
    /// Read `BlockState.canSurvive` without retaining any tick or wire-cache changes. The live
    /// signal inputs are read from `signal_reads`; effects requested by the evaluator stay in a
    /// fresh scratch queue that is dropped before returning.
    pub fn can_survive_read_only<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        signal_reads: &Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) -> bool {
        let mut ticks = Ticks::default();
        let mut sim = self.sim(level, &mut ticks);
        sim.signal_reads = Some(signal_reads);
        sim.can_survive(state, pos)
    }
    /// `FireBlock.getIgniteOdds` and `getBurnOdds` of `state` at `pos`, asked from its side
    /// `face`, as fire itself reads them: `(ignite, burn)`.
    pub fn fire_odds_read_only<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        signal_reads: &Ticks,
        pos: BlockPos,
        state: BlockStateId,
        face: Direction,
    ) -> (i32, i32) {
        let mut ticks = Ticks::default();
        let mut sim = self.sim(level, &mut ticks);
        sim.signal_reads = Some(signal_reads);
        sim.fire_odds(state, pos, face)
    }
    /// `BlockState.updateShape(level, ticks, pos, direction, neighbourPos,
    /// neighbourState, random)`: the state `state` at `pos` would take after its
    /// neighbour in `direction` became `neighbour` (ticks it requests are queued).
    #[allow(clippy::too_many_arguments)]
    pub fn update_shape<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        state: BlockStateId,
        pos: BlockPos,
        direction: Direction,
        neighbour_pos: BlockPos,
        neighbour: BlockStateId,
    ) -> BlockStateId {
        self.sim(level, ticks)
            .update_shape(state, pos, direction, neighbour_pos, neighbour)
    }
    /// `Block.updateFromNeighbourShapes`: a state adjusted to its neighbours.
    pub fn update_from_neighbour_shapes<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) -> BlockStateId {
        self.sim(level, ticks)
            .update_from_neighbour_shapes(state, pos)
    }
    /// `ServerLevel.updateNeighboursOnBlockSet`: what `/setblock` and `/fill` do for a block once it is in
    /// and its shape updates are done. They place it with `UPDATE_CLIENTS` and not `UPDATE_NEIGHBORS`, so
    /// `setBlock` notified no one: the replaced block's `affectNeighborsAfterRemoval` (when the block
    /// changed), then the neighbours' notice with the new block as its source, then the comparators' of a
    /// block with an analog output.
    pub fn update_neighbours_on_block_set<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        old: BlockStateId,
    ) {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        let block = sim.block_of(state);
        if sim.block_of(old) != block {
            sim.affect_neighbors_after_removal(old, pos, false);
        }
        sim.update_neighbors_at(pos, block);
        if sim.has_analog_output(state) {
            sim.update_neighbour_for_output_signal(pos, block);
        }
    }
    /// `ShulkerBoxBlockEntity.doNeighborUpdates`: the box's collision shape
    /// changes with its lid, so the neighbours' shapes are updated (flag 3)
    /// and then their `neighborChanged` runs, at the four points in `tick`
    /// where the lid starts or finishes opening or closing.
    pub fn shulker_neighbor_updates<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        let mut sim = self.sim(level, ticks);
        sim.update_neighbour_shapes(state, pos, 3, flags::UPDATE_LIMIT);
        let block = sim.block_of(state);
        sim.update_neighbors_at(pos, block);
    }
    /// `Level.updateNeighborsAt(pos, block)`: notify the six neighbours.
    pub fn update_neighbors_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
    ) {
        self.sim(level, ticks).update_neighbors_at(pos, block);
    }
    /// `LecternBlock.updateBelow` after a page or book changes.
    pub fn lectern_update_below<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks).lectern_update_below(pos, state);
    }
    /// `TrappedChestBlockEntity.signalOpenCount` after its opener count changes.
    pub fn trapped_chest_update_neighbors<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks)
            .trapped_chest_update_neighbors(pos, state);
    }
    /// `LightningRodBlock.updateNeighbours` after a strike.
    pub fn lightning_rod_update_neighbors<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks)
            .lightning_rod_update_neighbors(pos, state);
    }
    /// `Level.updateNeighbourForOutputSignal(pos, block)` for the block at
    /// `pos`: comparators beside it (or behind a conductor there) read their
    /// input again.
    pub fn update_neighbour_for_output_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        let mut sim = self.sim(level, ticks);
        let block = self.block(sim.state(pos));
        sim.update_neighbour_for_output_signal(pos, block);
    }
    /// `update` from `pos` (`Level.updateNeighborsAt`, `updateNeighborsAtExceptFromFacing` or
    /// `updateNeighbourForOutputSignal`), `block` the block that changed there.
    pub fn neighbour_update<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
        update: NeighbourUpdate,
    ) {
        self.sim(level, ticks).neighbour_update(pos, block, update);
    }
    /// `Level.neighborChanged(pos, block)`: the block at `pos` hears that `block` beside it
    /// changed, as a diode tells the block in front of it.
    pub fn neighbor_changed_at<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        block: BlockId,
    ) {
        self.sim(level, ticks).neighbor_changed_at(pos, block);
    }
    /// `Level.scheduleTick(pos, block, delay)` for the block at `pos`.
    pub fn schedule_tick<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        delay: i32,
    ) {
        let mut sim = self.sim(level, ticks);
        let block = self.block(sim.state(pos));
        sim.schedule_tick(pos, block, delay);
    }
    /// `BlockState.handleNeighborChanged(level, pos, changedBlock, orientation, movedByPiston)`
    /// for the state currently at `pos`.
    pub fn handle_neighbor_changed<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        changed: BlockId,
    ) {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        sim.neighbor_changed(state, pos, changed, false);
    }
    /// Entity collision with a block (`entityInside`) for the entity-sensing
    /// blocks: pressure plates, tripwires and buttons hit by arrows are
    /// re-evaluated through [`LevelAccess::count_entities`].
    pub fn entity_inside<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).entity_inside(pos);
    }
    /// Like [`Self::entity_inside`] when the block's current `state` has already been read.
    pub fn entity_inside_state<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        self.sim(level, ticks).entity_inside_state(pos, state);
    }
    /// Whether [`Self::entity_inside`] may do anything at a block of `state`:
    /// the entity-sensing blocks' classes it looks for. At any other block it
    /// only reads the state.
    pub fn senses_entities(&self, state: BlockStateId) -> bool {
        let data = self.data(state);
        data.is(classes::Class::BasePressurePlate)
            || data.is(classes::Class::DetectorRail)
            || data.is(classes::Class::Button)
            || data.is(classes::Class::TripWire)
    }
    /// `LilyPadBlock.entityInside` for a boat whose box is inside `pos`.
    pub fn boat_inside<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        self.sim(level, ticks).boat_inside(pos);
    }
    /// `DaylightDetectorBlock.tickEntity` of the daylight detector at `pos`:
    /// its signal follows the sky every 20 game ticks. The detector's ticker
    /// exists only where the dimension has sky light.
    pub fn tick_daylight_detector<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) {
        if !level.dimension_type().height.has_skylight || level.game_time() % 20 != 0 {
            return;
        }
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if sim.b.data(state).is(classes::Class::DaylightDetector) {
            sim.daylight_detector_update_signal(pos, state);
        }
    }
    /// `BigDripleafBlock.entityInside` for an entity whose box is inside
    /// `pos`: whether it is on the ground and its feet's y (`canEntityTilt`).
    pub fn entity_on_big_dripleaf<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        on_ground: bool,
        feet_y: f64,
    ) {
        self.sim(level, ticks)
            .big_dripleaf_entity_inside(pos, on_ground, feet_y);
    }
    /// `BigDripleafBlock.onProjectileHit`: true when a projectile hit a leaf.
    /// Unlike entityInside, this tilts powered leaves too.
    pub fn big_dripleaf_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> bool {
        self.sim(level, ticks).big_dripleaf_projectile_hit(pos)
    }
    /// `BellBlock.onProjectileHit` for a projectile that hit `face` of the
    /// block at `pos` at height `hit_y`. False when the block is not a bell
    /// or the hit missed the bell proper.
    pub fn bell_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        face: Direction,
        hit_y: f64,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        self.data(state).is(classes::Class::Bell)
            && sim.bell_hit(pos, state, face, hit_y - f64::from(pos.y))
    }
    /// `BellBlock.attemptToRing(entity, level, pos, null)`: a mob rings the
    /// bell from its facing. False when the block at `pos` is not a bell.
    pub fn bell_attempt_to_ring<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> bool {
        let mut sim = self.sim(level, ticks);
        let state = sim.state(pos);
        if !self.data(state).is(classes::Class::Bell) {
            return false;
        }
        let facing = sim.b.facing(state);
        sim.bell_ring(pos, state, facing);
        true
    }
    /// Redstone signal queries (`SignalGetter`).
    pub fn has_neighbor_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> bool {
        self.sim(level, ticks).has_neighbor_signal(pos)
    }
    pub fn best_neighbor_signal<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
    ) -> i32 {
        self.sim(level, ticks).best_neighbor_signal(pos)
    }
    /// `BlockState.onProjectileHit` of a target block (`TargetBlock`) hit by
    /// a projectile at `location` on the face with normal `face`; `arrow`
    /// for an `AbstractArrow`. Returns the output strength, or None when the
    /// block at `pos` is not a target block.
    pub fn target_projectile_hit<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        ticks: &mut Ticks,
        pos: BlockPos,
        location: [f64; 3],
        face: [i32; 3],
        arrow: bool,
    ) -> Option<i32> {
        self.sim(level, ticks)
            .target_projectile_hit(pos, location, face, arrow)
    }
}

/// One mutable view used by the ported behaviour code.
pub(crate) struct Sim<'a, L: LevelAccess + ?Sized> {
    pub b: &'a Behaviours,
    pub level: &'a mut L,
    pub ticks: &'a mut Ticks,
    /// A dry placement keeps its effects in `ticks` but reads live signal inputs.
    signal_reads: Option<&'a Ticks>,
    /// The carried block being settled, before it is written into the cell.
    landing_block: Option<(BlockPos, BlockStateId)>,
    /// Why a placement rule had no answer for its context (vanilla throws), noted by the rule
    /// and taken by `state_for_placement`, which returns it as its `Err`.
    placement_refusal: Option<DirectionalRefusal>,
    /// `RedstoneWireBlock.shouldSignal` is false while a wire samples its
    /// neighbours (`getBlockSignal`).
    pub wire_signal_off: std::cell::Cell<bool>,
    /// `LevelAccess::asks_can_sustain_plant`, read once on the first soil question.
    soil_listens: std::cell::Cell<Option<bool>>,
}
/// A read-only view of a level for the queries that change nothing: `SignalGetter`,
/// and the block, shape and moving-piston reads its wire connections ask. `Sim`
/// reads through one (`Sim::signals`), so a caller that holds the level shared, such
/// as a mod's read, gets the game's own answer.
pub struct Signals<'a, L: signal_access::SignalAccess + ?Sized> {
    pub(crate) b: &'a Behaviours,
    pub(crate) level: &'a L,
    pub(crate) ticks: &'a Ticks,
    /// `RedstoneWireBlock.shouldSignal` is false while a wire samples its
    /// neighbours (`getBlockSignal`).
    pub(crate) wire_signal_off: bool,
    /// This view's wire-shape cache id; see [`redstone::WireConnections`].
    pub(crate) view: u64,
    /// Set when a read needed a comparator output `ticks` doesn't hold.
    pub(crate) unknown_output: std::cell::Cell<bool>,
}
impl<'a, L: LevelAccess + ?Sized> Sim<'a, L> {
    /// This simulation's level, read-only. The view caches nothing: single
    /// reads do not repeat, and the shape paths pass states that are not the
    /// one at `pos` (a cross for a wire, a default state for a placement).
    /// Signal trees, which ask a wire's shape from every direction they probe,
    /// start at [`Self::query_signals`].
    pub(crate) fn signals(&self) -> Signals<'_, L> {
        let mut signals = self
            .b
            .uncached_signals(&*self.level, self.signal_reads.unwrap_or(self.ticks));
        signals.wire_signal_off = self.wire_signal_off.get();
        signals
    }
    /// A view for one signal tree: the wire shapes it computes are memoized for
    /// as long as it lives. See [`redstone::WireConnections`].
    pub(crate) fn query_signals(&self) -> Signals<'_, L> {
        let mut signals = self.signals();
        // A preview must not populate the live level's wire-shape cache.
        if self.signal_reads.is_none() {
            signals.view = self.ticks.wire_connections.next_view();
        }
        signals
    }
}
impl Behaviours {
    /// `level` read through the game's `SignalGetter`, for a caller holding it shared.
    pub fn signals<'a, L: signal_access::SignalAccess + ?Sized>(
        &'a self,
        level: &'a L,
        ticks: &'a Ticks,
    ) -> Signals<'a, L> {
        let mut signals = self.uncached_signals(level, ticks);
        signals.view = ticks.wire_connections.next_view();
        signals
    }

    /// Read signal inputs from `ticks` without touching its wire-shape cache.
    pub fn uncached_signals<'a, L: signal_access::SignalAccess + ?Sized>(
        &'a self,
        level: &'a L,
        ticks: &'a Ticks,
    ) -> Signals<'a, L> {
        Signals {
            b: self,
            level,
            ticks,
            wire_signal_off: false,
            view: 0,
            unknown_output: std::cell::Cell::new(false),
        }
    }
    /// Ask `Block.getStateForPlacement` with a resolved context, without placing the result.
    /// Give it a scratch level to discard writes and random draws. Signals may read live ticks;
    /// any ticks requested by the placement rule go into a separate, empty queue.
    /// A player context is taken as written. A directional context's `replace_clicked` is
    /// what `DirectionalPlaceContext.replacingClickedOnBlock()` reads from the clicked block
    /// here, whatever the caller wrote; a question vanilla throws on is refused.
    pub fn state_for_resolved_placement<L: LevelAccess + ?Sized>(
        &self,
        level: &mut L,
        signal_reads: &Ticks,
        block: BlockId,
        context: &PlacementContext,
    ) -> Result<Option<BlockStateId>, DirectionalRefusal> {
        let mut ticks = Ticks::default();
        let mut sim = self.sim(level, &mut ticks);
        sim.signal_reads = Some(signal_reads);
        let mut context = context.clone();
        sim.settle_replacing_clicked(&mut context)?;
        sim.state_for_placement(block, &context)
    }
    pub(crate) fn sim<'a, L: LevelAccess + ?Sized>(
        &'a self,
        level: &'a mut L,
        ticks: &'a mut Ticks,
    ) -> Sim<'a, L> {
        Sim {
            b: self,
            level,
            ticks,
            signal_reads: None,
            landing_block: None,
            placement_refusal: None,
            wire_signal_off: std::cell::Cell::new(false),
            soil_listens: std::cell::Cell::new(None),
        }
    }
}

#[cfg(test)]
mod dimension_key_tests {
    use super::*;

    /// A registered level has its own sea level; any other has its built-in level's, and the
    /// table clears.
    #[test]
    fn a_registered_level_has_its_own_sea_level() {
        let mut levels = SeaLevels::default();
        let pocket = LevelKey::parse("test:sea_pocket").unwrap();
        assert_eq!(levels.sea_level_of(pocket), 63);
        assert_eq!(levels.registered(pocket), None);
        levels.set(vec![(pocket, 120)]);
        assert_eq!(levels.sea_level_of(pocket), 120);
        assert_eq!(levels.registered(pocket), Some(120));
        assert_eq!(levels.sea_level_of(LevelKey::NETHER), 32);
        levels.set(Vec::new());
        assert_eq!(levels.sea_level_of(pocket), 63);
    }

    #[test]
    fn a_built_in_level_keeps_the_sea_level_its_generator_registered() {
        let mut levels = SeaLevels::default();
        // A superflat Overworld builds with -63, not the Overworld's 63.
        levels.register(LevelKey::OVERWORLD, -63);
        assert_eq!(levels.sea_level_of(LevelKey::OVERWORLD), -63);
        assert_eq!(levels.sea_level_of(LevelKey::NETHER), 32);
        levels.set(Vec::new());
        assert_eq!(levels.sea_level_of(LevelKey::OVERWORLD), 63);
    }

    #[test]
    fn dimension_and_key_round_trip_and_sea_levels() {
        for (dim, key, sea) in [
            (Dimension::Overworld, LevelKey::OVERWORLD, 63),
            (Dimension::Nether, LevelKey::NETHER, 32),
            (Dimension::End, LevelKey::END, 0),
        ] {
            assert_eq!(dim.key(), key);
            assert_eq!(Dimension::of_level(key), dim);
            assert_eq!(vanilla_sea_level(key), sea);
        }
        let custom = LevelKey::parse("example:sky").unwrap();
        assert_eq!(Dimension::of_level(custom), Dimension::Custom(custom));
        assert_eq!(Dimension::Custom(custom).key(), custom);
        assert_eq!(vanilla_sea_level(custom), 63);
    }
}

#[cfg(test)]
mod liquid_container_tests {
    use super::{tests::TestLevel, *};

    struct ContainerLevel {
        base: TestLevel,
        container: BlockStateId,
        accepts: Option<FluidKind>,
        filled: BlockStateId,
        replace_on_fill: Option<(BlockPos, BlockStateId)>,
    }

    impl BlockEntityNeighbors for ContainerLevel {}

    impl LevelAccess for ContainerLevel {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.base.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.base.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.base.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LevelRandom {
            self.base.random()
        }
        fn game_time(&self) -> i64 {
            self.base.game_time()
        }
        fn has_liquid_container_part(&self, state: BlockStateId) -> bool {
            state == self.container && self.accepts.is_some()
        }
        fn can_place_liquid(
            &self,
            _: BlockPos,
            state: BlockStateId,
            fluid: FluidKind,
            _: LiquidUser,
        ) -> Option<bool> {
            if state != self.container {
                return None;
            }
            self.accepts.map(|kind| kind == fluid)
        }
        fn place_liquid(
            &mut self,
            _: &mut Ticks,
            pos: BlockPos,
            state: BlockStateId,
            fluid: FluidState,
        ) -> Option<bool> {
            if state != self.container
                || !self
                    .accepts
                    .is_some_and(|kind| kind.same_family(fluid.kind()))
            {
                return None;
            }
            if let Some((neighbour, replacement)) = self.replace_on_fill {
                self.set_raw(neighbour, replacement);
            }
            Some(self.set_raw(pos, self.filled).is_some())
        }
    }

    #[test]
    #[ignore = "daily"]
    fn lava_bucket_fills_a_solid_non_template_container() {
        let fixture = tests::fixture();
        let b = &fixture.behaviours;
        let stone = fixture.registry.default_state("minecraft:stone").unwrap();
        let emerald = fixture
            .registry
            .default_state("minecraft:emerald_block")
            .unwrap();
        let at = BlockPos::new(0, 64, 0);
        let mut level = ContainerLevel {
            base: TestLevel::new(b),
            container: stone,
            accepts: Some(FluidKind::Lava),
            filled: emerald,
            replace_on_fill: None,
        };
        level.set_raw(at, stone);
        assert!(b.bucket_can_fill(&level, at, stone, FluidKind::Lava, LiquidUser::default()));
        assert_eq!(
            b.bucket_empty_as(
                &mut level,
                &mut Ticks::default(),
                at,
                None,
                BucketContent::Fluid(FluidKind::Lava),
                "minecraft:item.bucket.empty_lava",
                false,
                LiquidUser::default(),
            ),
            Some(at),
        );
        assert_eq!(level.block_state(at), emerald);
    }

    #[test]
    #[ignore = "daily"]
    fn refusing_container_stays_where_water_would_wash_it_away() {
        let fixture = tests::fixture();
        let b = &fixture.behaviours;
        let plant = fixture
            .registry
            .default_state("minecraft:dandelion")
            .unwrap();
        let water = fixture.registry.default_state("minecraft:water").unwrap();
        let source = BlockPos::new(0, 65, 0);
        let at = BlockPos::new(0, 64, 0);
        for accepts in [Some(FluidKind::Lava), None] {
            let mut level = ContainerLevel {
                base: TestLevel::new(b),
                container: plant,
                accepts,
                filled: plant,
                replace_on_fill: None,
            };
            level.set_raw(source, water);
            level.set_raw(at, plant);
            b.scheduled_fluid_tick(&mut level, &mut Ticks::default(), source);
            if accepts.is_some() {
                assert_eq!(level.block_state(at), plant);
            } else {
                assert!(
                    b.fluid(level.block_state(at))
                        .kind()
                        .same_family(FluidKind::Water)
                );
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn lateral_flow_does_not_destroy_a_target_changed_by_an_earlier_container() {
        let fixture = tests::fixture();
        let b = &fixture.behaviours;
        let state = |name| fixture.registry.default_state(name).unwrap();
        let source = BlockPos::new(0, 65, 0);
        let north = source.offset(0, 0, -1);
        let south = source.offset(0, 0, 1);
        let container = state("minecraft:dandelion");
        let stone = state("minecraft:stone");
        let filled = state("minecraft:emerald_block");
        let mut level = ContainerLevel {
            base: TestLevel::new(b),
            container,
            accepts: Some(FluidKind::FlowingWater),
            filled,
            replace_on_fill: Some((south, stone)),
        };
        level.set_raw(source, state("minecraft:water"));
        level.set_raw(source.offset(0, -1, 0), stone);
        level.set_raw(source.offset(-1, 0, 0), stone);
        level.set_raw(source.offset(1, 0, 0), stone);
        level.set_raw(north, container);
        // The other open side is equally close to a hole, but is applied second.
        b.scheduled_fluid_tick(&mut level, &mut Ticks::default(), source);
        assert_eq!(level.block_state(north), filled);
        assert_eq!(level.block_state(south), stone);
    }

    #[test]
    #[ignore = "daily"]
    fn lateral_flow_still_spreads_to_a_target_changed_to_another_washable_block() {
        let fixture = tests::fixture();
        let b = &fixture.behaviours;
        let state = |name| fixture.registry.default_state(name).unwrap();
        let source = BlockPos::new(0, 65, 0);
        let north = source.offset(0, 0, -1);
        let south = source.offset(0, 0, 1);
        let container = state("minecraft:dandelion");
        let stone = state("minecraft:stone");
        let wire = state("minecraft:redstone_wire");
        let mut level = ContainerLevel {
            base: TestLevel::new(b),
            container,
            accepts: Some(FluidKind::FlowingWater),
            filled: state("minecraft:emerald_block"),
            // Stands in for a neighbour update rewriting the target mid-spread,
            // the way a wire's power recompute does in a real cascade.
            replace_on_fill: Some((south, wire)),
        };
        level.set_raw(source, state("minecraft:water"));
        level.set_raw(source.offset(0, -1, 0), stone);
        level.set_raw(source.offset(-1, 0, 0), stone);
        level.set_raw(source.offset(1, 0, 0), stone);
        level.set_raw(north, container);
        b.scheduled_fluid_tick(&mut level, &mut Ticks::default(), source);
        // Vanilla's spreadTo acts on the live block: air tested, wire found, water
        // still washes the wire away instead of skipping the target.
        assert!(
            b.fluid(level.block_state(south))
                .kind()
                .same_family(FluidKind::Water)
        );
    }
}

#[cfg(test)]
mod entity_inside_state_tests {
    use super::{tests::TestLevel, *};

    struct SensingLevel {
        base: TestLevel,
        count: usize,
    }

    impl BlockEntityNeighbors for SensingLevel {}

    impl LevelAccess for SensingLevel {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.base.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.base.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.base.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LevelRandom {
            self.base.random()
        }
        fn game_time(&self) -> i64 {
            self.base.game_time()
        }
        fn count_entities(&self, _area: Aabb, _query: EntityQuery) -> usize {
            self.count
        }
        fn emit(&mut self, event: LevelEvent) {
            self.base.emit(event);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn entity_inside_state_matches_entity_inside_for_sensing_blocks() {
        let fixture = tests::fixture();
        let b = &fixture.behaviours;
        let state = |name| fixture.registry.default_state(name).unwrap();
        let at = BlockPos::new(0, 64, 0);
        let below = BlockPos::new(0, 63, 0);
        let stone = state("minecraft:stone");
        assert!(!b.senses_entities(stone));
        for block in [
            "minecraft:oak_pressure_plate",
            "minecraft:detector_rail",
            "minecraft:oak_button",
            "minecraft:tripwire",
        ] {
            let block_state = state(block);
            assert!(b.senses_entities(block_state), "{block}");
            let mut dense = SensingLevel {
                base: TestLevel::new(b),
                count: 1,
            };
            let mut sparse = SensingLevel {
                base: TestLevel::new(b),
                count: 1,
            };
            for level in [&mut dense, &mut sparse] {
                level.set_raw(below, stone);
                level.set_raw(at, block_state);
            }
            let mut dense_ticks = Ticks::default();
            let mut sparse_ticks = Ticks::default();
            b.entity_inside(&mut dense, &mut dense_ticks, at);
            b.entity_inside_state(&mut sparse, &mut sparse_ticks, at, block_state);
            assert_eq!(dense.block_state(at), sparse.block_state(at), "{block}");
            assert_eq!(dense.base.events, sparse.base.events, "{block}");
            assert_eq!(
                dense_ticks.has_block_tick(at, b.block(block_state)),
                sparse_ticks.has_block_tick(at, b.block(block_state)),
                "{block}"
            );
        }
    }
}

#[cfg(test)]
mod block_entity_neighbor_tests;

mod piston_reactions;
