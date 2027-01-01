//! A server's levels (`MinecraftServer.levels`), kept in deterministic slots while resting and swapped into the active turn one at a time.

#[path = "levels/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use super::level_life::{
    CloseProgress, CloseStep, LevelLife, LevelPin, LifePhase, MarkOutcome, PinMiss, SlotFault,
};
use super::transfer::{OpenScopes, PlayerRecordHomes, TransferBoundary};
use super::{
    Dim, ServerShared,
    creaking::CreakingLevelState,
    nether_portal::PortalLevelState,
    raids::RaidLevelState,
    sculk_server::{SculkLevelState, SculkState},
};
use mod_api::WorldEpoch;
use std::rc::Rc;
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::CommonLevel;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::end_state::EndLevelState;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_gameplay_common::game::native_entity_refs_common::{store_family, store_kind_id};
use sunrise_gameplay_common::game::transactions::LevelKey;
use sunrise_gameplay_common::hoppers::HopperState;
use sunrise_level::spans::time as span;
use sunrise_level::world::World;
use sunrise_level::{block_entity_ticks::BlockEntityLevelTicks, chunk_streamer::ChunkStreamer};
use sunrise_sim::store::{
    classes_generated::kind_spec,
    entity_store::EntityStore,
    family::Family,
    key::EntityKey,
    level_lifetime::{
        CloseRefused, LevelInstance, LevelLifetime, LevelLives, LevelPin as StorePin,
        LevelRegistryPin as _, PinMiss as StorePinMiss, RegisterRefused,
    },
    occupant::ServerOccupant,
    owner::ServerDirectory,
};
use sunrise_sim::{
    random_tick_sections::RandomTickSections,
    save::SaveDir,
    tick_chunk_membership::TickChunkMembership,
    ticket_levels::{ChunkTickets, PortalTicket},
    vanillagen::VanillaTerrain,
};
use sunrise_world::level::Ticks;

use crate::game::server_side::ServerTurn;
use crate::game::server_side::entity_io::{continue_past_refusals, is_publication_refusal};
use crate::game::server_side::native_departures::DrainReport;

#[cfg(feature = "test-support")]
pub trait LevelScopeTestExt {
    fn run_in_dim<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R>;
}

#[cfg(feature = "test-support")]
impl LevelScopeTestExt for crate::game::ServerGame<'_> {
    fn run_in_dim<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let id = self.test_admit(lp, super::admission::LevelChoice::fixture(dim));
        Some(self.run_in_level(lp, id, f).expect("fixture level"))
    }
}

/// A level's live entities counted from its store by kind, without a family-list scan.
pub(in crate::game) struct EntityCountView<'a> {
    store: &'a EntityStore<ServerOccupant>,
}

impl EntityCountView<'_> {
    pub(in crate::game::server_side) fn total(&self) -> usize {
        self.store.live_count()
    }

    pub(in crate::game::server_side) fn registry_counts(&self) -> Vec<(String, u32)> {
        let mut counts = std::collections::BTreeMap::<&'static str, u32>::new(); // LOOKUP
        for (_, base) in self.store.iter_live_bases() {
            if let Some(id) = store_kind_id(base.kind) {
                *counts.entry(id).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .map(|(id, n)| (id.to_owned(), n))
            .collect()
    }

    /// Live entities per storage family, indexed by `Family::index`.
    pub(in crate::game::server_side) fn by_family(&self) -> [usize; Family::COUNT] {
        let mut counts = [0; Family::COUNT];
        for (_, base) in self.store.iter_live_bases() {
            if let Some(family) = store_family(base.kind) {
                counts[family.index()] += 1;
            }
        }
        counts
    }

    /// `sunrise-report`'s loose entities: items, experience orbs, projectiles, minecarts and boats.
    pub(in crate::game::server_side) fn loose(&self) -> [usize; 5] {
        let counts = self.by_family();
        [
            Family::Item,
            Family::Orb,
            Family::Projectile,
            Family::Cart,
            Family::Boat,
        ]
        .map(|family| counts[family.index()])
    }
}

/// The counting view over a level's entity store.
pub(in crate::game) fn entity_counts(lv: &CommonLevel) -> EntityCountView<'_> {
    EntityCountView { store: &lv.store }
}

/// The ids of the level's live entities, their dragon parts, and any raw-backed store rows.
fn level_entity_ids(lv: &CommonLevel) -> Vec<u32> {
    let mut ids = Vec::new();
    for (key, base) in lv.store.view().iter_bases() {
        if !base.is_removed() {
            ids.push(base.id.get());
            ids.extend(lv.store.parts_of(key).map(|part| part.part_id.get()));
        } else if lv.store.raw(key).is_some() {
            ids.push(base.id.get());
        }
    }
    ids
}

fn should_run_idle_maintenance(paused: bool) -> bool {
    !paused
}

/// Per-level chunk ticket levels and random-tick section cache.
#[derive(Default)]
pub struct ChunkTickingLevelState {
    pub tickets: ChunkTickets,
    pub(in crate::game::server_side) random_tick_sections: RandomTickSections,
}

/// Per-level queued LAN block, entity, and critical-hit events.
#[derive(Default)]
pub struct LanEventLevelState {
    pub block_events: Vec<([i32; 3], i32, i32, u32)>,
    pub entity_events: Vec<(i32, i8)>,
    pub(in crate::game::server_side) critical_hits: Vec<(Option<u32>, i32, bool)>,
    /// Block log length recorded at this tick's chunk broadcast for the hub pass.
    pub(in crate::game) blocks_sent: Option<usize>,
}

/// The server's half of a level: what `ServerState` holds per level.
pub struct ServerLevel {
    pub streaming: ChunkStreamer,
    // Release streaming and the save reference before retiring entity bodies.
    pub save: ServerShared<Arc<SaveDir>>,
    pub tick_chunks: TickChunkMembership,
    pub chunk_ticking: ChunkTickingLevelState,
    /// Entity portal processes and cooldowns belong to this level's entities.
    pub portal_states: PortalLevelState,
    pub hoppers: HashMap<(i32, i32, i32), HopperState>,
    pub(in crate::game::server_side) lectern_pulses: Vec<((i32, i32, i32), i32)>,
    pub lid_openers: HashMap<(i32, i32, i32), i32>,
    pub(in crate::game::server_side) lid_opener_entities:
        sunrise_core::fast_hash::FxHashMap<(i32, i32, i32), u64>, // LOOKUP
    pub lan_events: Vec<super::QueuedLevelEvent>,
    pub(in crate::game) codec_cache: crate::game::server_side::codec_cache::CodecContextCache,
    pub lan_queues: LanEventLevelState,
    /// This level's row in the LAN hub; set whenever a hub and this level are both open.
    pub(in crate::game) hub_level: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
    pub anims: BlockEntityLevelTicks,
    pub raiding: RaidLevelState,
    pub(in crate::game) chunk_spawn_enemies: bool,
    pub sculk: SculkLevelState,
    pub(in crate::game::server_side) creaking: CreakingLevelState,
    /// Natural spawning's candidate cache: each level keeps its own players' squares.
    pub(in crate::game::server_side) spawn_scratch: super::natural_spawning::SpawnScratch,
    /// `ServerChunkCache.lastSpawnState`: spawnable chunks and each `MobCategory`'s count.
    pub(in crate::game) spawn_counts: Option<(i32, [i32; 8])>,
    /// The ender dragon fight (game/mobs/dragon.rs); only the End's is ever loaded.
    pub fight: super::dragon::Fight,
    /// The others' view this level's mobs read during its walk.
    pub(in crate::game) seen: crate::game::server_side::creatures_server::seen_cache::SeenCache,
    pub mob_outputs: sunrise_gameplay_common::game::creatures::MobOutputLog,
    pub tick_pass: u64,
}

impl ServerLevel {
    /// The row while a hub runs; asking without a hub is a bug.
    pub fn hub_level(&self) -> sunrise_sim::lan::hub::levels::HubLevelId {
        self.hub_level
            .expect("a level open beside a LAN hub has a hub row")
    }

    pub(in crate::game) fn set_hub_level(
        &mut self,
        id: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
    ) {
        self.hub_level = id;
    }

    pub fn advance_tick_pass(
        &mut self,
        bodies: &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
    ) -> u64 {
        if self.tick_pass >= u64::MAX - 1 {
            bodies.reset_ticked_passes();
            self.tick_pass = 1;
        } else {
            self.tick_pass += 1;
        }
        self.tick_pass
    }

    pub fn was_ticked(
        &self,
        bodies: &sunrise_gameplay_common::game::resident_state::LevelBodies,
        key: EntityKey,
    ) -> bool {
        bodies.was_ticked(key, self.tick_pass)
    }
}

/// One level's storage reached where it stands, in place or at home, for a restore that runs no callback.
pub(in crate::game) struct PhysicalLevel<'a> {
    pub level: &'a mut CommonLevel,
    pub server: &'a mut ServerLevel,
}

/// One open level: the two boxes a turn holds while the level is its own.
pub struct LevelRecord {
    pub common: Box<CommonLevel>,
    pub server: Box<ServerLevel>,
}

impl LevelRecord {
    /// This level's ticket levels, for its readiness to send (`lan::hub::LevelNow`).
    pub(in crate::game) fn ticket_levels(&self) -> sunrise_sim::ticket_levels::Levels {
        self.server.chunk_ticking.tickets.levels()
    }

    #[cfg(test)]
    pub(in crate::game::server_side) fn replace_save_for_test(&mut self, save: Arc<SaveDir>) {
        self.server.save.0 = save;
    }

    /// Whether `obstructs` returns `true` for any live `blocksBuilding` entity in this level without allocating.
    pub(super) fn any_building_blocker(
        &self,
        mut obstructs: impl FnMut(sunrise_core::geometry::Aabb) -> bool,
    ) -> bool {
        let lv = &self.common;
        lv.store.iter_live_bases().any(|(key, base)| {
            kind_spec(base.kind)
                .is_some_and(|spec| matches!(spec.family, Family::Mob | Family::Dragon))
                && lv.store.bounds(key).is_some_and(&mut obstructs)
        }) || lv
            .bodies
            .non_mob_building_blocker_boxes(
                &lv.store,
                lv.bodies
                    .carts
                    .iter()
                    .filter_map(|(key, cart)| lv.store.base(key).map(|base| cart.bounds(base))),
            )
            .any(obstructs)
    }
}

impl crate::game::ServerGame<'_> {
    /// The actor scopes and store edits still open, across the installed and every parked level.
    pub(in crate::game) fn open_scopes(&self, lp: &ServerTurn) -> OpenScopes {
        let levels = &self.server.levels.0;
        let parked_edits = levels
            .parked_stores()
            .map(|store| store.journal().depth() as u32)
            .sum::<u32>();
        OpenScopes {
            actor_scopes: self.server.players.depth() + levels.depth(),
            edits: lp.common.lv.store.journal().depth() as u32 + parked_edits,
        }
    }

    /// Like `open_scopes`, but the active `run_level_tick` frame's own level scopes count as closed.
    pub(in crate::game) fn level_tick_open_scopes(&self, lp: &ServerTurn) -> OpenScopes {
        let levels = &self.server.levels.0;
        let parked_edits = levels
            .parked_stores()
            .map(|store| store.journal().depth() as u32)
            .sum::<u32>();
        let level_scopes = match levels.level_tick_depth() {
            Some(d) => {
                debug_assert!(levels.depth() >= d);
                levels.depth() - d
            }
            None => levels.depth(),
        };
        OpenScopes {
            actor_scopes: self.server.players.depth() + level_scopes,
            edits: lp.common.lv.store.journal().depth() as u32 + parked_edits,
        }
    }

    pub(in crate::game) fn transfer_boundary_mut(&mut self) -> &mut TransferBoundary {
        self.server.levels.0.transfer_boundary_mut()
    }
}

/// Which passes of the server tick the level in place runs: the first
/// reads the network (`Hub::poll`), the last ends the tick for every player
/// (`Hub::end_tick`). A tick with one level is both. `running` is the
/// tick rate manager's answer for this server tick, asked once before the
/// levels (`MinecraftServer.tickServer`); `None` outside `tick_server`.
#[derive(Clone, Copy)]
pub struct Pass {
    pub first: bool,
    pub last: bool,
    pub running: Option<bool>,
}

impl Default for Pass {
    fn default() -> Self {
        Self {
            first: true,
            last: true,
            running: None,
        }
    }
}

pub(in crate::game) enum ServerTickPhase {
    Level(usize, Dim),
    IdleLevel(Dim),
    Connections,
}

/// `MinecraftServer.tickChildren`: finish the level phase before ticking connections.
pub(in crate::game) fn server_tick_phases<'a>(
    dimensions: &'a [Dim],
    active: &'a [Dim],
) -> impl Iterator<Item = ServerTickPhase> + 'a {
    let mut active = active.iter().copied().enumerate().peekable();
    dimensions
        .iter()
        .copied()
        .map(move |dim| match active.next_if(|(_, next)| *next == dim) {
            Some((index, _)) => ServerTickPhase::Level(index, dim),
            None => ServerTickPhase::IdleLevel(dim),
        })
        .chain(std::iter::once(ServerTickPhase::Connections))
}

/// How long a server tick took and what it spent the time in.
pub struct TickTiming {
    pub wall_ms: f32,
    pub cpu_ms: Option<f32>,
    /// Spans recorded inside the tick only, in observation order.
    pub raw: Vec<sunrise_level::spans::Span>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::game) struct LevelSlotId {
    index: u32,
    generation: u32,
}

enum SlotState {
    Vacant {
        generation: u32,
        next_free: Option<u32>,
    },
    Home {
        generation: u32,
        record: LevelRecord,
        life: Rc<LevelLife>,
    },
    /// The turn holds the boxes; `life` may carry a fault while the turn still owns them.
    InTurn {
        generation: u32,
        instance: u64,
        life: Rc<LevelLife>,
    },
    /// Produced only by stop's root path; `None` while the turn holds the root's boxes.
    Shell {
        generation: u32,
        life: Rc<LevelLife>,
        record: Option<LevelRecord>,
    },
    /// Parked after a fault: the record and close progress stay until stop finishes them once.
    Faulted {
        generation: u32,
        life: Rc<LevelLife>,
        record: Option<LevelRecord>,
    },
}

impl SlotState {
    fn generation(&self) -> u32 {
        match self {
            Self::Vacant { generation, .. }
            | Self::Home { generation, .. }
            | Self::InTurn { generation, .. }
            | Self::Shell { generation, .. }
            | Self::Faulted { generation, .. } => *generation,
        }
    }

    fn life(&self) -> Option<&Rc<LevelLife>> {
        match self {
            Self::Vacant { .. } => None,
            Self::Home { life, .. }
            | Self::InTurn { life, .. }
            | Self::Shell { life, .. }
            | Self::Faulted { life, .. } => Some(life),
        }
    }

    fn instance(&self) -> Option<u64> {
        self.life().map(|life| life.key.instance)
    }

    fn is_home(&self) -> bool {
        matches!(self, Self::Home { .. })
    }

    /// The slot the turn's boxes belong to: in turn, or the root shell while the turn holds it.
    fn holds_turn_boxes(&self) -> bool {
        matches!(self, Self::InTurn { .. } | Self::Shell { record: None, .. })
    }

    fn with_generation(self, generation: u32) -> Self {
        match self {
            Self::Vacant { next_free, .. } => Self::Vacant {
                generation,
                next_free,
            },
            Self::Home { record, life, .. } => Self::Home {
                generation,
                record,
                life,
            },
            Self::InTurn { instance, life, .. } => Self::InTurn {
                generation,
                instance,
                life,
            },
            Self::Shell { life, record, .. } => Self::Shell {
                generation,
                life,
                record,
            },
            Self::Faulted { life, record, .. } => Self::Faulted {
                generation,
                life,
                record,
            },
        }
    }
}

struct LevelSlot {
    /// The stable index its `LevelSlotId`s name; the slot itself moves to keep `slots` in rank order.
    index: u32,
    dim: Dim,
    state: SlotState,
    /// Open `run_in_level` scopes that return to this slot.
    pins: u32,
}

/// What a transfer commit writes: both stores, the server directory, the lifetimes and the player homes.
pub(in crate::game) struct CommitParts<'a> {
    pub source: &'a mut EntityStore<ServerOccupant>,
    pub dest: &'a mut EntityStore<ServerOccupant>,
    pub directory: &'a mut ServerDirectory,
    pub lives: &'a LevelLives,
    pub homes: &'a mut PlayerRecordHomes,
}

/// The store of a healthy parked slot holding exactly `lifetime`.
fn parked_store(
    slot: &mut LevelSlot,
    lifetime: LevelLifetime,
) -> Option<&mut EntityStore<ServerOccupant>> {
    match &mut slot.state {
        SlotState::Home { record, life, .. }
            if !life.is_faulted() && life.lifetime() == lifetime =>
        {
            Some(&mut record.common.store)
        }
        _ => None,
    }
}

/// Takes a player body that left for another level out of `edit`'s store, as a transfer commit does: its passengers off, off its vehicle, then unregistered with its directory row.
pub(in crate::game) fn retire_player_body(
    edit: &mut sunrise_sim::store::entity_store::ServerEdit<'_>,
    body: sunrise_sim::lan::player_record::PlayerBody,
) -> bool {
    let occupant = ServerOccupant::Player(body);
    edit.eject_passengers(occupant);
    edit.stop_riding(occupant);
    edit.unregister_player_body(body).is_ok()
}

/// Whether the turn holds `lifetime`'s boxes in a healthy, non-shell slot.
fn holds_installed(slot: &LevelSlot, lifetime: LevelLifetime) -> bool {
    matches!(&slot.state, SlotState::InTurn { life, .. } if !life.is_faulted() && life.lifetime() == lifetime)
}

#[must_use]
pub(in crate::game) struct LevelToken {
    from: LevelSlotId,
    target: LevelSlotId,
    depth: u32,
    prev_level_tick_depth: Option<u32>,
    as_level_tick: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotEntered {
    Stale,
    ShellLevel,
    ClientRole,
    Opening,
    Closing,
    Faulted,
    Poisoned,
}

impl std::fmt::Display for NotEntered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stale => "the level is not open",
            Self::ShellLevel => "the level is closing",
            Self::ClientRole => "a client holds no levels",
            Self::Opening => "the level is still opening",
            Self::Closing => "the level is being closed",
            Self::Faulted => "the level faulted and takes no more work",
            Self::Poisoned => "the level registry is broken",
        })
    }
}

impl std::error::Error for NotEntered {}

/// Why an admission did not give a level.
#[derive(Debug)]
pub(in crate::game) enum EnterFailure {
    /// The registry refused (stale id, the root shell, a faulted or poisoned registry, a client).
    Refused(NotEntered),
    /// The level was not open and opening it failed.
    Open(Box<dyn std::error::Error>),
}

impl From<NotEntered> for EnterFailure {
    fn from(why: NotEntered) -> Self {
        Self::Refused(why)
    }
}

impl std::fmt::Display for EnterFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => why.fmt(f),
            Self::Open(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for EnterFailure {}

#[derive(Debug)]
pub(in crate::game) struct Busy;

/// Why a record did not get a slot; the record comes back and its minted lifetime is retired.
pub(in crate::game) enum InsertRefused {
    /// The dimension already has a slot.
    Occupied(LevelRecord),
    /// The registry would not witness the record's instance: it is open or retired already.
    Lifetime(LevelRecord, RegisterRefused),
}

impl InsertRefused {
    pub(in crate::game) fn why(&self) -> String {
        match self {
            Self::Occupied(record) => format!("{} is already open", record.common.dim().id()),
            Self::Lifetime(record, why) => {
                format!("{} has no lifetime: {why}", record.common.dim().id())
            }
        }
    }
}

/// A record whose lifetime the registry minted and that has no slot yet: `insert_minted` slots it, `forget_minted` retires it.
#[must_use]
pub(in crate::game) struct Minted {
    record: LevelRecord,
    life: Rc<LevelLife>,
}

impl Minted {
    /// The registry's exact witness, which a staged hub row and every store pin name.
    pub(in crate::game) fn lifetime(&self) -> LevelLifetime {
        self.life.lifetime()
    }
}

/// A rest invariant that failed: one slot's, which faults only that slot, or the registry's, which poisons it.
#[derive(Clone, Debug)]
pub(in crate::game) enum RestFault {
    Slot { key: LevelKey, why: String },
    Registry(&'static str),
}

impl std::fmt::Display for RestFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Slot { key, why } => write!(f, "level {}#{}: {why}", key.dim.id(), key.instance),
            Self::Registry(why) => write!(f, "level registry: {why}"),
        }
    }
}

/// What `rest_root` could not do; it never panics, so a record it cannot park comes back here.
#[must_use]
pub(in crate::game) struct ReleaseReport {
    pub(in crate::game) fault: Option<RestFault>,
    pub(in crate::game) orphan: Option<LevelRecord>,
}

impl ReleaseReport {
    fn clean() -> Self {
        Self {
            fault: None,
            orphan: None,
        }
    }

    pub(in crate::game) fn into_result(self) -> std::result::Result<(), RestFault> {
        self.fault.map_or(Ok(()), Err)
    }
}

/// Which lifecycle step may enter a lifetime that is not `Live`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum EntryTicket {
    Opening,
    Closing,
}

/// Held only by stop: the one key that reaches a faulted slot's parts.
pub(in crate::game) struct StopTicket(());

/// Why a level outlives a stop or a registry clear: its lifetime cannot be retired yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Retention {
    Held { pins: u32 },
    Transaction,
    Departures,
    Unfinished,
}

/// A level that stays registered, with its record, because ending it now would drop owed work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct RetainedLevel {
    pub(in crate::game) dim: Dim,
    pub(in crate::game) why: Retention,
}

impl std::fmt::Display for RetainedLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let id = self.dim.id();
        match self.why {
            Retention::Held { pins } => write!(f, "{id} is still held ({pins} pins)"),
            Retention::Transaction => write!(f, "{id} is referenced by an unsettled transaction"),
            Retention::Departures => write!(f, "{id} still owes leave notices"),
            Retention::Unfinished => write!(f, "{id} has close steps nobody could run"),
        }
    }
}

/// Stop's terminal result: the first panic and every level that had to stay registered.
#[derive(Debug, Default)]
pub struct StopOutcome {
    pub(in crate::game) panic: Option<String>,
    pub(in crate::game) retained: Vec<RetainedLevel>,
}

impl StopOutcome {
    /// The one error text a shutdown reports for this outcome.
    pub(in crate::game) fn failure(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(text) = &self.panic {
            parts.push(format!("the server shutdown panicked: {text}"));
        }
        if !self.retained.is_empty() {
            let levels: Vec<String> = self.retained.iter().map(ToString::to_string).collect();
            parts.push(format!("levels stayed open at stop: {}", levels.join("; ")));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// A shutdown that left levels open: what it still owes once they settle, parked beside the levels it waits on.
#[derive(Debug)]
pub(in crate::game) struct RetainedShutdown {
    pub(in crate::game) levels: Vec<RetainedLevel>,
    pub(in crate::game) dedicated: bool,
    pub(in crate::game) failure: Option<String>,
}

/// Every open level of the server, in a generation-checked slab kept in `MinecraftServer.levels` order.
#[derive(Default)]
pub struct Levels {
    /// Slots in rank order, unannounced ones after announced ones in insertion order, vacant ones last.
    slots: Vec<LevelSlot>,
    /// `positions[index]` is where the slot `index` names sits in `slots`.
    positions: Vec<u32>,
    free: Option<u32>,
    base_generation: u32,
    slot_of: sunrise_core::fast_hash::FxHashMap<Dim, LevelSlotId>, // LOOKUP
    by_instance: sunrise_core::fast_hash::FxHashMap<u64, LevelSlotId>, // LOOKUP
    builtin_slots: [Option<LevelSlotId>; 3],
    root: Option<LevelSlotId>,
    turn: Option<LevelSlotId>,
    depth: u32,
    /// The `depth` the active `run_level_tick` frame opened at, which a scheduled level-tick drain may stand in.
    level_tick_depth: Option<u32>,
    /// Whether a transfer drain is running; a drain never re-enters itself.
    draining_transfers: bool,
    order: Vec<Dim>,
    tick_order: Vec<Dim>,
    tick_dimensions: Vec<Dim>,
    incarnations: Vec<LevelIncarnation>,
    scope: LevelRegistryScope,
    reset_generation: u64,
    /// The lifecycle step allowed into one lifetime that is opening or closing.
    ticket: Option<(u64, EntryTicket)>,
    /// Levels mods asked to save (`level_request_save`), each once, at the start of the next server tick.
    pub requested_saves: Vec<Dim>,
    /// Levels mods opened while the server runs, and pending open/unload requests.
    pub runtime: super::runtime_levels::RuntimeTable,
    /// Recent cross-level entity transfers (`from -> (to, tick)`) for kill-credit lookup.
    travels: sunrise_core::fast_hash::FxHashMap<u32, (u32, i64)>, // LOOKUP
    /// A registry fault: every entry refuses with `Poisoned` from here on.
    poisoned: Option<&'static str>,
    /// The one lifetime authority: it witnesses every slot's instance and counts every hold on it, from any layer.
    lives: LevelLives,
    /// The server-wide wire-id router over every open level's store.
    directory: ServerDirectory,
    /// Where each player record's body lives, for transfers that carry players.
    player_homes: PlayerRecordHomes,
    /// Transfer intents raised in turns, drained once every scope has closed.
    transfer_boundary: TransferBoundary,
    /// What the hub's clocks were last synced against; entering the same level with nothing changed skips the sync.
    clock_synced: Option<ClockSyncMark>,
    /// The shutdown that stopped with levels still open, until they settle and it finishes.
    retained_shutdown: Option<RetainedShutdown>,
}

/// Every input of the hub clock sync, with the level it was entered for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockSyncMark {
    level: LevelKey,
    clocks: u64,
    advancing: bool,
    wire: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelId {
    pub(in crate::game) key: LevelKey,
    slot: LevelSlotId,
    epoch: Option<WorldEpoch>,
    scope: LevelRegistryScope,
    opened: (u64, u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct LevelRegistryScope(u64);

impl Default for LevelRegistryScope {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("level registry identities exhausted"),
        )
    }
}

pub(in crate::game) enum LevelResidence {
    Installed,
    Home(Dim),
}

struct LevelIncarnation {
    dim: Dim,
    generation: u64,
    open: bool,
}

/// The slots that hold no record yet in the iteration order of `Levels::iter_home_mut`.
const VACANT_RANK: usize = usize::MAX;

impl Levels {
    #[inline(always)]
    fn at(&self, index: u32) -> Option<&LevelSlot> {
        self.slots
            .get(*self.positions.get(index as usize)? as usize)
    }

    #[inline(always)]
    fn at_mut(&mut self, index: u32) -> Option<&mut LevelSlot> {
        let position = *self.positions.get(index as usize)? as usize;
        self.slots.get_mut(position)
    }

    /// The slot `id` names, only while its generation is current.
    #[inline(always)]
    fn live(&self, id: LevelSlotId) -> Option<&LevelSlot> {
        self.at(id.index)
            .filter(|slot| slot.state.generation() == id.generation)
    }

    #[inline(always)]
    fn live_mut(&mut self, id: LevelSlotId) -> Option<&mut LevelSlot> {
        self.at_mut(id.index)
            .filter(|slot| slot.state.generation() == id.generation)
    }

    /// Whether `life` may be entered now: `Live`, or opening or closing under that step's ticket.
    fn admits(&self, life: &LevelLife) -> std::result::Result<(), NotEntered> {
        if life.is_faulted() {
            return Err(NotEntered::Faulted);
        }
        let ticket = self
            .ticket
            .filter(|&(instance, _)| instance == life.key.instance)
            .map(|(_, ticket)| ticket);
        match life.phase() {
            LifePhase::Live => Ok(()),
            LifePhase::Opening if ticket == Some(EntryTicket::Opening) => Ok(()),
            LifePhase::Opening => Err(NotEntered::Opening),
            LifePhase::Closing(_) if ticket == Some(EntryTicket::Closing) => Ok(()),
            LifePhase::Closing(_) => Err(NotEntered::Closing),
            LifePhase::Retired => Err(NotEntered::Stale),
        }
    }

    /// The loaded-only lookup behind `LevelId::loaded`: never opens, and skips opening, closing, faulted and shell slots.
    pub(in crate::game) fn locate_open(
        &self,
        dim: Dim,
        epoch: Option<WorldEpoch>,
        installed: LevelKey,
    ) -> Option<LevelId> {
        if self.poisoned.is_some() {
            return None;
        }
        let slot = self.slot(dim)?;
        let (instance, life) = match &self.live(slot)?.state {
            SlotState::Home { life, .. } => (life.key.instance, life),
            SlotState::InTurn { instance, life, .. } if *instance == installed.instance => {
                (*instance, life)
            }
            _ => return None,
        };
        if life.phase() != LifePhase::Live || life.is_faulted() {
            return None;
        }
        Some(LevelId {
            key: LevelKey { dim, instance },
            slot,
            epoch,
            scope: self.scope,
            opened: self.incarnation(dim)?,
        })
    }

    /// The storage lifetime a slot holds now, in any non-vacant state.
    fn slot_instance(&self, slot: LevelSlotId) -> Option<u64> {
        self.live(slot)?.state.instance()
    }

    pub(in crate::game) fn locate_exact(
        &self,
        id: LevelId,
        epoch: Option<WorldEpoch>,
        installed: LevelKey,
    ) -> Option<LevelResidence> {
        if id.scope != self.scope || self.locate_open(id.key.dim, epoch, installed)? != id {
            return None;
        }
        Some(if id.key.instance == installed.instance {
            LevelResidence::Installed
        } else {
            LevelResidence::Home(id.key.dim)
        })
    }

    #[inline(always)]
    pub(in crate::game) fn incarnation(&self, dim: Dim) -> Option<(u64, u64)> {
        let generation = self
            .incarnations
            .iter()
            .find(|level| level.dim == dim)
            .map_or(Some(0), |level| level.open.then_some(level.generation))?;
        Some((self.reset_generation, generation))
    }

    #[inline(always)]
    pub(in crate::game) fn open_incarnation(&mut self, dim: Dim) {
        if let Some(level) = self.incarnations.iter_mut().find(|level| level.dim == dim) {
            level.generation = level
                .generation
                .checked_add(1)
                .expect("level incarnations exhausted");
            level.open = true;
        } else {
            self.incarnations.push(LevelIncarnation {
                dim,
                generation: 1,
                open: true,
            });
        }
    }

    #[inline(always)]
    fn close_incarnation(&mut self, dim: Dim) {
        if let Some(level) = self.incarnations.iter_mut().find(|level| level.dim == dim) {
            level.open = false;
        } else {
            self.incarnations.push(LevelIncarnation {
                dim,
                generation: 0,
                open: false,
            });
        }
    }

    pub(in crate::game) fn home_target_visible(&self, dim: Dim, target: &Target) -> Option<bool> {
        let home = self.home(dim)?;
        Some(
            home.common
                .persist
                .is_target_visible(&home.common.store, target),
        )
    }

    /// Note that entity `from` arrived in another level as `to` at `now` (kept 100 ticks for kill credit).
    pub(in crate::game::server_side) fn note_travel(&mut self, from: u32, to: u32, now: i64) {
        // ORDER-FREE: expiry is a per-entry age test, whatever the visit order.
        self.travels.retain(|_, &mut (_, at)| now - at <= 100);
        self.travels.insert(from, (to, now));
    }

    /// The id the entity `from` arrived with in another level, if it travelled lately.
    pub(in crate::game::server_side) fn travelled(&self, from: u32) -> Option<u32> {
        self.travels.get(&from).map(|&(to, _)| to)
    }

    /// Queue `dim` to be saved at the start of the next server tick, deduplicated.
    pub fn request_save(&mut self, dim: Dim) {
        if !self.requested_saves.contains(&dim) {
            self.requested_saves.push(dim);
        }
    }

    /// Whether a save of `dim` is still waiting for a tick that admits saves.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn save_pending(&self, dim: Dim) -> bool {
        self.requested_saves.contains(&dim)
    }

    /// Drop a save of `dim` still waiting for a tick: its level is gone.
    pub(in crate::game::server_side) fn cancel_requested_save(&mut self, dim: Dim) {
        self.requested_saves.retain(|saved| *saved != dim);
    }

    /// Whether mods have already been notified of any level opening.
    pub fn has_loaded_levels(&self) -> bool {
        !self.order.is_empty()
    }

    /// Clears the registry like `clear_retired`; a level it had to keep is logged.
    pub fn clear(&mut self) {
        for kept in self.clear_retired(&|_| false) {
            log::error!("a registry clear kept a level: {kept}");
        }
    }

    /// The shutdown parked for the levels it waits on, replacing an older one.
    pub(in crate::game) fn park_shutdown(&mut self, shutdown: RetainedShutdown) {
        self.retained_shutdown = Some(shutdown);
    }

    /// The parked shutdown, handed to whoever resumes it.
    pub(in crate::game) fn take_shutdown(&mut self) -> Option<RetainedShutdown> {
        self.retained_shutdown.take()
    }

    /// Whether a shutdown still waits on levels.
    pub(in crate::game) fn has_parked_shutdown(&self) -> bool {
        self.retained_shutdown.is_some()
    }

    /// Why `slot` must outlive a clear or a stop: a hold on its lifetime, a transaction that still references a parked level (`busy` by instance), or leave notices it still owes.
    fn retention(slot: &mut LevelSlot, busy: &dyn Fn(u64) -> bool) -> Option<Retention> {
        let pins = slot
            .pins
            .saturating_add(slot.state.life().map_or(0, |life| life.pins()));
        if pins > 0 {
            return Some(Retention::Held { pins });
        }
        if matches!(
            slot.state,
            SlotState::Home { .. } | SlotState::Faulted { .. }
        ) && slot.state.instance().is_some_and(busy)
        {
            return Some(Retention::Transaction);
        }
        let owes = match &mut slot.state {
            SlotState::Home { record, .. }
            | SlotState::Faulted {
                record: Some(record),
                ..
            }
            | SlotState::Shell {
                record: Some(record),
                ..
            } => !record.common.store.departures().is_empty(),
            _ => false,
        };
        if owes {
            return Some(Retention::Departures);
        }
        matches!(
            slot.state,
            SlotState::Faulted {
                record: Some(_),
                ..
            }
        )
        .then_some(Retention::Unfinished)
    }

    /// What keeps `dim` registered after stop's close ran: nothing once its slot is gone or is the root shell.
    pub(in crate::game) fn stop_leftover(
        &mut self,
        dim: Dim,
        busy: &dyn Fn(u64) -> bool,
    ) -> Option<RetainedLevel> {
        let id = self.slot(dim)?;
        let slot = self.live_mut(id)?;
        let why = Self::retention(slot, busy).or_else(|| match &slot.state {
            SlotState::Shell { .. } => None,
            state => {
                let drained = state.life().is_some_and(|life| {
                    life.progress().contains(CloseProgress::DEPARTURES_DRAINED)
                });
                Some(if drained {
                    Retention::Unfinished
                } else {
                    Retention::Departures
                })
            }
        })?;
        Some(RetainedLevel { dim, why })
    }

    /// Clears every level nothing holds, keeping the active turn's slot and every level a pin, a transaction or owed departures still hold, each at its place in the announced order; the kept ones come back.
    pub(in crate::game) fn clear_retired(
        &mut self,
        busy: &dyn Fn(u64) -> bool,
    ) -> Vec<RetainedLevel> {
        assert_eq!(
            self.depth, 0,
            "Levels::clear called inside an open level scope"
        );
        debug_assert!(
            self.turn.is_some() || self.root.is_none(),
            "Levels::clear at rest would leave root naming a dropped level"
        );
        let turn_id = self.turn;
        let max_gen = self
            .slots
            .iter()
            .map(|slot| slot.state.generation())
            .fold(self.base_generation, u32::max);
        let next_base = max_gen
            .checked_add(1)
            .expect("level slot generations exhausted");
        let mut kept: Vec<(LevelSlot, bool)> = Vec::new();
        let mut retained = Vec::new();
        let mut dropped = Vec::new();
        for mut slot in std::mem::take(&mut self.slots) {
            let Some(life) = slot.state.life().cloned() else {
                dropped.push(slot);
                continue;
            };
            let is_turn = turn_id.is_some_and(|id| {
                id.index == slot.index && id.generation == slot.state.generation()
            });
            if is_turn {
                debug_assert!(slot.state.holds_turn_boxes(), "turn slot is not in turn");
                kept.push((slot, true));
            } else if let Some(why) = Self::retention(&mut slot, busy) {
                retained.push(RetainedLevel { dim: slot.dim, why });
                kept.push((slot, false));
            } else {
                self.abandon_life(&life);
                dropped.push(slot);
            }
        }
        self.positions.clear();
        self.free = None;
        self.base_generation = next_base;
        self.slot_of.clear();
        self.by_instance.clear();
        self.builtin_slots = [None; 3];
        self.root = None;
        self.turn = None;
        self.depth = 0;
        self.level_tick_depth = None;
        self.draining_transfers = false;
        self.ticket = None;
        self.clock_synced = None;
        self.order
            .retain(|dim| retained.iter().any(|kept| kept.dim == *dim));
        self.reset_generation = self
            .reset_generation
            .checked_add(1)
            .expect("level registry generations exhausted");
        self.incarnations
            .retain(|level| retained.iter().any(|kept| kept.dim == level.dim));
        self.tick_order.clear();
        self.tick_dimensions.clear();
        self.requested_saves.clear();
        self.runtime.clear();
        for (slot, is_turn) in kept {
            let generation = self.base_generation;
            let index = u32::try_from(self.slots.len()).expect("level slab capacity exhausted");
            let id = LevelSlotId { index, generation };
            let LevelSlot {
                dim, state, pins, ..
            } = slot;
            let state = state.with_generation(generation);
            if let Some(instance) = state.instance() {
                self.by_instance.insert(instance, id);
            }
            self.slots.push(LevelSlot {
                index,
                dim,
                state,
                pins: if is_turn { 0 } else { pins },
            });
            self.positions.push(index);
            self.index_slot(dim, id);
            if is_turn {
                self.turn = Some(id);
                self.root = Some(id);
            }
        }
        drop(dropped);
        retained
    }

    /// Fixtures: mark `active`'s incarnation open again after a fixture reset.
    #[cfg(any(test, feature = "test-support"))]
    #[inline(always)]
    pub fn reset_active_closed_for_test(&mut self, active: Dim) {
        if self.incarnation(active).is_none() {
            self.open_incarnation(active);
        }
    }

    /// A slot's rank: its dimension's position in `order`, unannounced ones after every announced one.
    fn rank(&self, dim: Dim) -> usize {
        self.order
            .iter()
            .position(|&level| level == dim)
            .unwrap_or(self.order.len())
    }

    /// Stable-sorts the slots by `order` rank, vacant ones last, and re-points every stable index; records never move.
    fn reorder(&mut self) {
        let order = &self.order;
        self.slots.sort_by_key(|slot| match slot.state {
            SlotState::Vacant { .. } => VACANT_RANK,
            _ => order
                .iter()
                .position(|&level| level == slot.dim)
                .unwrap_or(order.len()),
        });
        for (position, slot) in self.slots.iter().enumerate() {
            self.positions[slot.index as usize] =
                u32::try_from(position).expect("level slab capacity exhausted");
        }
    }

    #[inline(always)]
    fn builtin_slot_entry(dim: Dim) -> Option<usize> {
        match dim {
            Dim::Overworld => Some(0),
            Dim::Nether => Some(1),
            Dim::End => Some(2),
            Dim::Extra(_) => None,
        }
    }

    #[inline(always)]
    fn index_slot(&mut self, dim: Dim, id: LevelSlotId) {
        self.slot_of.insert(dim, id);
        if let Some(b) = Self::builtin_slot_entry(dim) {
            self.builtin_slots[b] = Some(id);
        }
    }

    #[inline(always)]
    fn unindex_slot(&mut self, dim: Dim) {
        self.slot_of.remove(&dim);
        if let Some(b) = Self::builtin_slot_entry(dim) {
            self.builtin_slots[b] = None;
        }
    }

    fn alloc_slot(&mut self, dim: Dim, make_state: impl FnOnce(u32) -> SlotState) -> LevelSlotId {
        let id = if let Some(index) = self.free {
            let slot = self.at_mut(index).expect("free list names a slot");
            let SlotState::Vacant {
                generation,
                next_free,
            } = slot.state
            else {
                unreachable!("free list entry is not Vacant");
            };
            slot.dim = dim;
            slot.state = make_state(generation);
            slot.pins = 0;
            self.free = next_free;
            LevelSlotId { index, generation }
        } else {
            let index = u32::try_from(self.slots.len()).expect("level slab capacity exhausted");
            let generation = self.base_generation;
            self.slots.push(LevelSlot {
                index,
                dim,
                state: make_state(generation),
                pins: 0,
            });
            self.positions.push(index);
            LevelSlotId { index, generation }
        };
        if let Some(instance) = self.slot_instance(id) {
            self.by_instance.insert(instance, id);
        }
        self.index_slot(dim, id);
        self.reorder();
        id
    }

    /// Returns the slot id if `dim` currently occupies an unpinned `Home` slot.
    fn closable_home_slot(&self, dim: Dim) -> Option<LevelSlotId> {
        let id = self.slot(dim)?;
        let slot = self.live(id)?;
        let SlotState::Home { life, .. } = &slot.state else {
            return None;
        };
        (slot.pins == 0 && life.pins() == 0).then_some(id)
    }

    /// Inserts a resting `Live` level into a free or new slab slot; refuses an already occupied `Dim`.
    #[cfg(test)]
    pub(in crate::game) fn insert(
        &mut self,
        record: LevelRecord,
    ) -> std::result::Result<LevelSlotId, InsertRefused> {
        let minted = self.mint(record, LifePhase::Live)?;
        self.insert_minted(minted).map(|(slot, _)| slot)
    }

    /// Witnesses `record`'s instance in the registry's `LevelLives`, starting in `phase`; nothing is slotted yet.
    pub(in crate::game) fn mint(
        &mut self,
        record: LevelRecord,
        phase: LifePhase,
    ) -> std::result::Result<Minted, InsertRefused> {
        match self.register_life(LevelKey::of(&record.common), phase) {
            Ok(life) => Ok(Minted { record, life }),
            Err(why) => Err(InsertRefused::Lifetime(record, why)),
        }
    }

    /// Slots a minted record as `Home` and hands back its lifetime; an occupied `Dim` retires the minted lifetime.
    pub(in crate::game) fn insert_minted(
        &mut self,
        minted: Minted,
    ) -> std::result::Result<(LevelSlotId, Rc<LevelLife>), InsertRefused> {
        let dim = minted.record.common.dim();
        if self.slot(dim).is_some() {
            return Err(InsertRefused::Occupied(self.forget_minted(minted)));
        }
        let Minted { record, life } = minted;
        let kept = Rc::clone(&life);
        let slot = self.alloc_slot(dim, |generation| SlotState::Home {
            generation,
            record,
            life,
        });
        Ok((slot, kept))
    }

    /// Retires a minted lifetime that never got a slot and gives its record back to be dropped.
    pub(in crate::game) fn forget_minted(&mut self, minted: Minted) -> LevelRecord {
        let Minted { record, life } = minted;
        self.retire_or_abandon(&life, "a lifetime with no slot was held");
        record
    }

    /// The witness of one lifetime from the registry's own `LevelLives`; its instance is the storage's.
    fn register_life(
        &mut self,
        key: LevelKey,
        phase: LifePhase,
    ) -> std::result::Result<Rc<LevelLife>, RegisterRefused> {
        let instance = LevelInstance::new(key.instance)
            .expect("CommonLevel numbers its storage lifetimes from one");
        let name = sunrise_core::level_key::LevelKey::from_interned_id(key.dim.id());
        let watch = self.lives.register(name, instance)?;
        Ok(LevelLife::new(key, watch, phase))
    }

    /// Ends `life` in the registry; refused while anything holds it, and then nothing changes.
    fn retire_life(&mut self, life: &LevelLife) -> std::result::Result<(), CloseRefused> {
        self.lives.close(life.lifetime().instance)?;
        self.directory.retire_level(life.lifetime().instance);
        if life.phase() != LifePhase::Retired {
            life.set_phase(LifePhase::Retired);
        }
        Ok(())
    }

    /// Ends `life` even while held, for paths that drop its storage regardless; a cut hold poisons the registry.
    fn retire_or_abandon(&mut self, life: &LevelLife, held: &'static str) {
        match self.retire_life(life) {
            Ok(()) | Err(CloseRefused::NotOpen) => {}
            Err(CloseRefused::Busy { pins }) => {
                log::error!(
                    "level {}#{} ended under {pins} holds",
                    life.key.dim.id(),
                    life.key.instance
                );
                self.abandon_life(life);
                self.poison(held);
            }
        }
    }

    /// A registry reset drops `life` with its slot; holds it cuts are reported, never kept open.
    fn abandon_life(&mut self, life: &LevelLife) {
        if life.phase() != LifePhase::Retired {
            life.set_phase(LifePhase::Retired);
        }
        self.directory.retire_level(life.lifetime().instance);
        if let Some((lifetime, cut)) = self.lives.abandon(life.lifetime().instance)
            && cut != 0
        {
            log::error!(
                "level {}#{} was dropped under {cut} holds",
                life.key.dim.id(),
                lifetime.instance.get()
            );
        }
    }

    /// The one lifetime authority, for store edits and transfer publications: its pins hold the count close checks.
    pub(in crate::game) fn lives(&self) -> &LevelLives {
        &self.lives
    }

    #[allow(dead_code)]
    pub(in crate::game) fn lives_mut(&mut self) -> &mut LevelLives {
        &mut self.lives
    }

    /// How deep `run_in_level` nests now; guest exits drain only at depth zero, a scheduled level-tick drain at the active `run_level_tick` frame's depth.
    pub(in crate::game) fn depth(&self) -> u32 {
        self.depth
    }

    pub(in crate::game) fn level_tick_depth(&self) -> Option<u32> {
        self.level_tick_depth
    }

    pub(in crate::game) fn is_draining_transfers(&self) -> bool {
        self.draining_transfers
    }

    pub(in crate::game) fn set_draining_transfers(&mut self, active: bool) {
        self.draining_transfers = active;
    }

    pub(in crate::game) fn directory(&self) -> &ServerDirectory {
        &self.directory
    }

    pub(in crate::game) fn directory_mut(&mut self) -> &mut ServerDirectory {
        &mut self.directory
    }

    pub(in crate::game) fn player_homes(&self) -> &PlayerRecordHomes {
        &self.player_homes
    }

    #[allow(dead_code)]
    pub(in crate::game) fn player_homes_mut(&mut self) -> &mut PlayerRecordHomes {
        &mut self.player_homes
    }

    pub(in crate::game) fn transfer_boundary(&self) -> &TransferBoundary {
        &self.transfer_boundary
    }

    pub(in crate::game) fn transfer_boundary_mut(&mut self) -> &mut TransferBoundary {
        &mut self.transfer_boundary
    }

    /// Lends the boundary out so its drain can reach the whole game; `restore_transfer_boundary` puts it back.
    pub(in crate::game) fn take_transfer_boundary(&mut self) -> TransferBoundary {
        std::mem::take(&mut self.transfer_boundary)
    }

    /// Intents raised while the boundary was out go through its publish queue, so the placeholder stays empty.
    pub(in crate::game) fn restore_transfer_boundary(&mut self, boundary: TransferBoundary) {
        assert!(
            self.transfer_boundary.is_empty(),
            "a transfer intent bypassed the boundary while it drained"
        );
        self.transfer_boundary = boundary;
    }

    /// The exact lifetime `key` names while a slot carries it.
    pub(in crate::game) fn lifetime_of_key(&self, key: LevelKey) -> Option<LevelLifetime> {
        self.life(key).map(|life| life.lifetime())
    }

    /// A store pin on exactly `lifetime`, refused for a faulted, shell, retired or unslotted instance.
    pub(in crate::game) fn pin_lifetime(
        &self,
        lifetime: LevelLifetime,
    ) -> std::result::Result<StorePin, StorePinMiss> {
        let slot = self
            .by_instance
            .get(&lifetime.instance.get())
            .and_then(|&id| self.live(id));
        match slot.map(|slot| &slot.state) {
            Some(SlotState::Home { life, .. } | SlotState::InTurn { life, .. })
                if !life.is_faulted() && life.phase() != LifePhase::Retired =>
            {
                self.lives.pin(lifetime)
            }
            Some(_) => Err(StorePinMiss::Retired),
            None => self.lives.pin(lifetime).and(Err(StorePinMiss::Retired)),
        }
    }

    pub(in crate::game) fn clear_all_mob_outputs(&mut self) {
        for slot in &mut self.slots {
            match &mut slot.state {
                SlotState::Home { record, .. }
                | SlotState::Faulted {
                    record: Some(record),
                    ..
                }
                | SlotState::Shell {
                    record: Some(record),
                    ..
                } => record.server.mob_outputs.clear(),
                SlotState::Vacant { .. }
                | SlotState::InTurn { .. }
                | SlotState::Faulted { record: None, .. }
                | SlotState::Shell { record: None, .. } => {}
            }
        }
    }

    /// Every parked level's store, for open-edit counts across levels.
    pub(in crate::game) fn parked_stores(
        &self,
    ) -> impl Iterator<Item = &EntityStore<ServerOccupant>> {
        self.iter_home().map(|(_, level)| &level.common.store)
    }

    /// The parked level holding exactly `instance`, for reads that must not swap levels.
    pub(in crate::game) fn parked_level_by_instance(
        &self,
        instance: LevelInstance,
    ) -> Option<(&CommonLevel, &ServerLevel)> {
        let id = *self.by_instance.get(&instance.get())?;
        match &self.live(id)?.state {
            SlotState::Home { record, life, .. } if life.lifetime().instance == instance => {
                Some((&record.common, &record.server))
            }
            _ => None,
        }
    }

    pub(in crate::game) fn bind_parked_player_directory(
        &mut self,
        instance: LevelInstance,
        body: sunrise_sim::lan::player_record::PlayerBody,
        id: mod_api::EntityId,
        uuid: u128,
    ) -> Option<std::result::Result<(), sunrise_sim::store::owner::ServerClash>> {
        let slot_id = *self.by_instance.get(&instance.get())?;
        let position = *self.positions.get(slot_id.index as usize)? as usize;
        let slot = self.slots.get_mut(position)?;
        if slot.state.generation() != slot_id.generation {
            return None;
        }
        let SlotState::Home { record, life, .. } = &mut slot.state else {
            return None;
        };
        if life.lifetime().instance != instance
            || life.is_faulted()
            || life.phase() == LifePhase::Retired
        {
            return None;
        }
        let pin = self.lives.pin(life.lifetime()).ok()?;
        let mut edit = record
            .common
            .store
            .edit_server_direct(&mut self.directory, pin);
        Some(edit.bind_player_directory(body, id, uuid))
    }

    pub(in crate::game) fn unbind_parked_player_directory(
        &mut self,
        instance: LevelInstance,
        body: sunrise_sim::lan::player_record::PlayerBody,
        id: mod_api::EntityId,
        uuid: u128,
    ) -> bool {
        let Some(&slot_id) = self.by_instance.get(&instance.get()) else {
            return false;
        };
        let Some(&position) = self.positions.get(slot_id.index as usize) else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(position as usize) else {
            return false;
        };
        if slot.state.generation() != slot_id.generation {
            return false;
        }
        let SlotState::Home { record, life, .. } = &mut slot.state else {
            return false;
        };
        if life.lifetime().instance != instance
            || life.is_faulted()
            || life.phase() == LifePhase::Retired
        {
            return false;
        }
        let Ok(pin) = self.lives.pin(life.lifetime()) else {
            return false;
        };
        let mut edit = record
            .common
            .store
            .edit_server_direct(&mut self.directory, pin);
        edit.unbind_player_directory(body, id, uuid)
    }

    /// Retires one player body (and its directory row) from the parked level holding exactly `instance`.
    pub(in crate::game) fn unregister_parked_player_body(
        &mut self,
        instance: LevelInstance,
        body: sunrise_sim::lan::player_record::PlayerBody,
    ) -> bool {
        let Some(&slot_id) = self.by_instance.get(&instance.get()) else {
            return false;
        };
        let Some(&position) = self.positions.get(slot_id.index as usize) else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(position as usize) else {
            return false;
        };
        if slot.state.generation() != slot_id.generation {
            return false;
        }
        let SlotState::Home { record, life, .. } = &mut slot.state else {
            return false;
        };
        if life.lifetime().instance != instance
            || life.is_faulted()
            || life.phase() == LifePhase::Retired
            || record.common.store.player_body(body).is_none()
        {
            return false;
        }
        let Ok(pin) = self.lives.pin(life.lifetime()) else {
            return false;
        };
        let mut edit = record
            .common
            .store
            .edit_server_direct(&mut self.directory, pin);
        retire_player_body(&mut edit, body)
    }

    /// The two stores a transfer commit moves between, with the registry parts it writes; `installed` is the turn's.
    pub(in crate::game) fn commit_parts<'a>(
        &'a mut self,
        installed: &'a mut EntityStore<ServerOccupant>,
        from: LevelLifetime,
        to: LevelLifetime,
    ) -> Option<CommitParts<'a>> {
        if from.instance == to.instance {
            return None;
        }
        let Levels {
            slots,
            positions,
            by_instance,
            directory,
            lives,
            player_homes,
            ..
        } = self;
        let position = |lifetime: LevelLifetime| -> Option<usize> {
            let id = *by_instance.get(&lifetime.instance.get())?;
            let position = *positions.get(id.index as usize)? as usize;
            let slot = slots.get(position)?;
            (slot.state.generation() == id.generation).then_some(position)
        };
        let (from_at, to_at) = (position(from)?, position(to)?);
        let installed_lifetime = installed.lifetime();
        let (source, dest) = if installed_lifetime == from {
            if !holds_installed(&slots[from_at], from) {
                return None;
            }
            (installed, parked_store(&mut slots[to_at], to)?)
        } else if installed_lifetime == to {
            if !holds_installed(&slots[to_at], to) {
                return None;
            }
            (parked_store(&mut slots[from_at], from)?, installed)
        } else {
            let [a, b] = slots.get_disjoint_mut([from_at, to_at]).ok()?;
            (parked_store(a, from)?, parked_store(b, to)?)
        };
        Some(CommitParts {
            source,
            dest,
            directory,
            lives,
            homes: player_homes,
        })
    }

    #[inline(always)]
    pub(in crate::game) fn slot(&self, dim: Dim) -> Option<LevelSlotId> {
        match dim {
            Dim::Overworld => self.builtin_slots[0],
            Dim::Nether => self.builtin_slots[1],
            Dim::End => self.builtin_slots[2],
            Dim::Extra(_) => self.slot_of.get(&dim).copied(),
        }
    }

    #[inline(always)]
    pub(in crate::game) fn get(&self, id: LevelSlotId) -> Option<&LevelRecord> {
        match &self.live(id)?.state {
            SlotState::Home { record, .. } => Some(record),
            _ => None,
        }
    }

    #[inline(always)]
    pub(in crate::game) fn get_mut(&mut self, id: LevelSlotId) -> Option<&mut LevelRecord> {
        match &mut self.live_mut(id)?.state {
            SlotState::Home { record, .. } => Some(record),
            _ => None,
        }
    }

    #[inline(always)]
    pub(in crate::game) fn turn(&self) -> Option<LevelSlotId> {
        self.turn
    }

    /// Takes an unpinned parked slot (`Home`, or `Faulted` for stop) out of the slab and retires its lifetime.
    #[allow(dead_code)]
    pub(in crate::game) fn close(
        &mut self,
        id: LevelSlotId,
    ) -> std::result::Result<LevelRecord, Busy> {
        let next_free = self.free;
        let Some(slot) = self.live(id) else {
            return Err(Busy);
        };
        let parked = matches!(
            slot.state,
            SlotState::Home { .. }
                | SlotState::Faulted {
                    record: Some(_),
                    ..
                }
        );
        let Some(life) = slot.state.life().cloned() else {
            return Err(Busy);
        };
        if slot.pins > 0 || !parked {
            return Err(Busy);
        }
        match self.retire_life(&life) {
            Ok(()) => {}
            Err(CloseRefused::Busy { .. }) => return Err(Busy),
            Err(CloseRefused::NotOpen) => {
                self.poison("a slot's lifetime is not open in the registry");
                return Err(Busy);
            }
        }
        let Some(slot) = self.live_mut(id) else {
            return Err(Busy);
        };
        let next_gen = id
            .generation
            .checked_add(1)
            .expect("level slot generations exhausted");
        let dim = slot.dim;
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation: next_gen,
                next_free,
            },
        );
        let record = match state {
            SlotState::Home { record, .. }
            | SlotState::Faulted {
                record: Some(record),
                ..
            } => record,
            _ => unreachable!("checked parked above"),
        };
        self.by_instance.remove(&life.key.instance);
        self.free = Some(id.index);
        self.unindex_slot(dim);
        if self.root == Some(id) {
            self.root = None;
        }
        self.reorder();
        Ok(record)
    }

    #[cfg(test)]
    #[inline(always)]
    pub(in crate::game) fn is_pinned(&self, dim: Dim) -> bool {
        let Some(slot) = self.slot(dim).and_then(|id| self.live(id)) else {
            return false;
        };
        slot.pins > 0 || slot.state.life().is_some_and(|life| life.pins() > 0)
    }

    /// Validates `id` for scoped entry and mints a return token without mutating slab state.
    pub(in crate::game) fn begin(
        &mut self,
        id: LevelSlotId,
    ) -> std::result::Result<LevelToken, NotEntered> {
        if self.poisoned.is_some() {
            return Err(NotEntered::Poisoned);
        }
        let Some(slot) = self.live(id) else {
            return Err(NotEntered::Stale);
        };
        match &slot.state {
            SlotState::Vacant { .. } | SlotState::InTurn { .. } => return Err(NotEntered::Stale),
            SlotState::Shell { .. } => return Err(NotEntered::ShellLevel),
            SlotState::Faulted { .. } => return Err(NotEntered::Faulted),
            SlotState::Home { life, .. } => self.admits(life)?,
        }
        let Some(from) = self.turn else {
            return Err(NotEntered::Stale);
        };
        Ok(LevelToken {
            from,
            target: id,
            depth: self.depth + 1,
            prev_level_tick_depth: self.level_tick_depth,
            as_level_tick: false,
        })
    }

    /// Stop's entry: like `begin`, and it also admits a parked faulted slot so stop can finish its unset steps installed.
    pub(in crate::game) fn begin_stop(
        &mut self,
        id: LevelSlotId,
        _stop: &StopTicket,
    ) -> std::result::Result<LevelToken, NotEntered> {
        let Some(slot) = self.live(id) else {
            return Err(NotEntered::Stale);
        };
        match &slot.state {
            SlotState::Home { .. }
            | SlotState::Faulted {
                record: Some(_), ..
            } => {}
            SlotState::Shell { .. } => return Err(NotEntered::ShellLevel),
            _ => return Err(NotEntered::Stale),
        }
        let Some(from) = self.turn else {
            return Err(NotEntered::Stale);
        };
        Ok(LevelToken {
            from,
            target: id,
            depth: self.depth + 1,
            prev_level_tick_depth: self.level_tick_depth,
            as_level_tick: false,
        })
    }

    /// Moves a parked record into the turn and gives back the boxes the turn held; the slot becomes `InTurn`.
    fn swap_into_turn(&mut self, index: u32, lp: &mut ServerTurn) -> LevelRecord {
        let slot = self.at_mut(index).expect("swap target names a slot");
        let generation = slot.state.generation();
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation,
                next_free: None,
            },
        );
        let (mut record, life) = match state {
            SlotState::Home { record, life, .. }
            | SlotState::Faulted {
                record: Some(record),
                life,
                ..
            } => (record, life),
            other => {
                slot.state = other;
                unreachable!("slot {} has no parked record to install", slot.dim.id());
            }
        };
        std::mem::swap(&mut lp.common.lv, &mut record.common);
        std::mem::swap(&mut lp.lv, &mut record.server);
        let instance = lp.common.lv.store.instance();
        lp.common.lv.store.turn_changes_mut().ensure_level(instance);
        slot.state = SlotState::InTurn {
            generation,
            instance: lp.common.lv.instance_id(),
            life,
        };
        record
    }

    /// Parks boxes that just left the turn in their slot: `Faulted` when the lifetime faulted meanwhile, the shell's record for the root shell.
    fn park_from_turn(
        &mut self,
        index: u32,
        record: LevelRecord,
    ) -> std::result::Result<(), LevelRecord> {
        let Some(slot) = self.at_mut(index) else {
            return Err(record);
        };
        let generation = slot.state.generation();
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation,
                next_free: None,
            },
        );
        slot.state = match state {
            SlotState::InTurn { life, .. } if life.is_faulted() => SlotState::Faulted {
                generation,
                life,
                record: Some(record),
            },
            SlotState::InTurn { life, .. } => SlotState::Home {
                generation,
                record,
                life,
            },
            SlotState::Shell {
                life, record: None, ..
            } => SlotState::Shell {
                generation,
                life,
                record: Some(record),
            },
            other => {
                slot.state = other;
                return Err(record);
            }
        };
        Ok(())
    }

    /// Moves the turn's boxes to its slot with a pin and swaps the target's boxes into `lp`.
    pub(in crate::game) fn swap_in(&mut self, token: &LevelToken, lp: &mut ServerTurn) {
        debug_assert_eq!(self.turn, Some(token.from));
        debug_assert_ne!(token.from.index, token.target.index);
        let outgoing = self.swap_into_turn(token.target.index, lp);
        if self.park_from_turn(token.from.index, outgoing).is_err() {
            unreachable!("swap_in origin slot is not in turn");
        }
        if let Some(from) = self.at_mut(token.from.index) {
            from.pins += 1;
        }
        self.turn = Some(token.target);
        self.depth += 1;
        debug_assert_eq!(self.depth, token.depth);
        if token.as_level_tick {
            self.level_tick_depth = Some(self.depth);
        }
    }

    /// Restores the scope's origin slot into `lp` and releases its pin.
    pub(in crate::game) fn swap_out(&mut self, token: LevelToken, lp: &mut ServerTurn) {
        let current = self.turn.expect("swap_out with no turn");
        if current != token.from {
            debug_assert_ne!(token.from.index, current.index);
            let outgoing = self.swap_into_turn(token.from.index, lp);
            if self.park_from_turn(current.index, outgoing).is_err() {
                unreachable!("swap_out current slot is not in turn");
            }
            self.turn = Some(token.from);
        }
        if let Some(from) = self.at_mut(token.from.index) {
            from.pins -= 1;
        }
        self.depth -= 1;
        debug_assert_eq!(self.depth, token.depth - 1);
        self.level_tick_depth = token.prev_level_tick_depth;
    }

    fn retarget(&mut self, target: LevelSlotId, lp: &mut ServerTurn) {
        let current = self.turn.expect("retarget with no turn");
        if current != target {
            debug_assert_ne!(target.index, current.index);
            let outgoing = self.swap_into_turn(target.index, lp);
            if self.park_from_turn(current.index, outgoing).is_err() {
                unreachable!("retarget current slot is not in turn");
            }
            self.turn = Some(target);
        }
        if self.depth == 0 {
            self.root = Some(target);
        }
    }

    /// Installs `incoming` in the turn slot and hands back the level it displaced, whose lifetime stays open unslotted.
    fn replace_turn_slot(&mut self, lp: &mut ServerTurn, incoming: Minted) -> Minted {
        let Minted { mut record, life } = incoming;
        std::mem::swap(&mut lp.common.lv, &mut record.common);
        std::mem::swap(&mut lp.lv, &mut record.server);
        let instance = lp.common.lv.store.instance();
        lp.common.lv.store.turn_changes_mut().ensure_level(instance);
        let displaced = self.rekey_turn(life);
        let life = displaced.expect("a turn slot carries a lifetime");
        Minted { record, life }
    }

    fn claim_in_turn(&mut self, dim: Dim, instance: u64) -> LevelSlotId {
        assert!(self.slot(dim).is_none(), "{} already has a slot", dim.id());
        let life = self
            .register_life(LevelKey { dim, instance }, LifePhase::Live)
            .unwrap_or_else(|why| panic!("{} cannot be claimed: {why}", dim.id()));
        let id = self.alloc_slot(dim, |generation| SlotState::InTurn {
            generation,
            instance,
            life,
        });
        self.turn = Some(id);
        self.root = Some(id);
        self.depth = 0;
        self.level_tick_depth = None;
        self.draining_transfers = false;
        id
    }

    /// Whether `lp` belongs to the turn currently held by this registry.
    #[inline(always)]
    pub(in crate::game) fn holds_turn(&self, lp: &ServerTurn) -> bool {
        let Some(slot) = self.turn.and_then(|id| self.live(id)) else {
            return false;
        };
        slot.state.holds_turn_boxes()
            && slot.state.instance() == Some(lp.common.lv.instance_id())
            && slot.dim == lp.common.lv.dim()
    }

    /// Registers a turn built in hand during world construction as the registry's root and active turn slot.
    pub(in crate::game) fn claim_turn(&mut self, lp: &ServerTurn) {
        self.claim_in_turn(lp.common.lv.dim(), lp.common.lv.instance_id());
    }

    /// Whether the level in turn can start a new lifetime as `dim`.
    pub(in crate::game) fn check_adoption(&self, active: Dim, dim: Dim) -> Result<()> {
        let Some(slot) = self.turn.and_then(|id| self.live(id)) else {
            return Err("no level is in turn".into());
        };
        let home = slot.dim;
        if !slot.state.holds_turn_boxes() {
            return Err(format!("{}'s slot is not in turn", home.id()).into());
        }
        let holds = slot.pins + slot.state.life().map_or(0, |life| life.pins());
        if holds != 0 {
            return Err(format!("{} is held by {holds} pins", home.id()).into());
        }
        let shell = matches!(slot.state, SlotState::Shell { .. });
        if home != dim {
            if self.slot(dim).is_some() {
                return Err(format!("{} is already open", dim.id()).into());
            }
            if shell {
                return Err(format!("{} is the closed level", home.id()).into());
            }
        }
        if active != dim && shell {
            return Err(format!("{} is the closed level", active.id()).into());
        }
        Ok(())
    }

    /// Re-keys the active turn slot to `dim`; a new `instance` is a new lifetime, and the old one retires through the registry.
    pub(in crate::game) fn adopt_turn(&mut self, dim: Dim, instance: u64) {
        let unchanged =
            self.turn
                .and_then(|id| self.live(id))
                .is_some_and(|slot| match &slot.state {
                    SlotState::InTurn { life, .. } => {
                        life.key.instance == instance && life.key.dim == dim
                    }
                    _ => false,
                });
        if unchanged {
            return;
        }
        let life = match self.register_life(LevelKey { dim, instance }, LifePhase::Live) {
            Ok(life) => life,
            Err(why) => {
                log::error!("{}#{instance} cannot be adopted: {why}", dim.id());
                self.poison("an adopted lifetime was refused by the registry");
                return;
            }
        };
        if let Some(old) = self.rekey_turn(life) {
            self.retire_or_abandon(&old, "an adopted level replaced a held lifetime");
        }
    }

    /// Puts `life` in the turn slot as `InTurn` and hands back the lifetime it carried, not retired.
    fn rekey_turn(&mut self, life: Rc<LevelLife>) -> Option<Rc<LevelLife>> {
        let turn_id = self.turn.expect("rekey_turn with no turn");
        let slot = self.live_mut(turn_id).expect("rekey_turn slot is gone");
        let old_dim = slot.dim;
        let generation = slot.state.generation();
        let (dim, instance) = (life.key.dim, life.key.instance);
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::InTurn {
                generation,
                instance,
                life,
            },
        );
        debug_assert!(state.holds_turn_boxes(), "rekey_turn slot is not in turn");
        slot.dim = dim;
        let old = state.life().cloned();
        if let Some(old) = &old
            && old.key.instance != instance
        {
            self.by_instance.remove(&old.key.instance);
        }
        self.by_instance.insert(instance, turn_id);
        if old_dim != dim {
            self.unindex_slot(old_dim);
            self.index_slot(dim, turn_id);
            self.reorder();
        }
        old
    }

    /// Takes the resting root level into a turn; refused while poisoned or already inside a turn.
    #[inline(always)]
    pub(in crate::game) fn take_root(&mut self) -> std::result::Result<LevelRecord, &'static str> {
        if let Some(why) = self.poisoned {
            return Err(why);
        }
        if self.turn.is_some() {
            return Err("no level at rest: this call is already inside a turn");
        }
        let root = self
            .root
            .ok_or("no level at rest: this call is already inside a turn")?;
        let slot = self
            .live_mut(root)
            .ok_or("no level at rest: this call is already inside a turn")?;
        let generation = slot.state.generation();
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation,
                next_free: None,
            },
        );
        let mut record = match state {
            SlotState::Home { record, life, .. }
            | SlotState::Faulted {
                record: Some(record),
                life,
                ..
            } => {
                slot.state = SlotState::InTurn {
                    generation,
                    instance: record.common.instance_id(),
                    life,
                };
                record
            }
            SlotState::Shell {
                life,
                record: Some(record),
                ..
            } => {
                slot.state = SlotState::Shell {
                    generation,
                    life,
                    record: None,
                };
                record
            }
            other => {
                slot.state = other;
                return Err("no level at rest: this call is already inside a turn");
            }
        };
        let instance = record.common.store.instance();
        record
            .common
            .store
            .turn_changes_mut()
            .ensure_level(instance);
        self.turn = Some(root);
        Ok(record)
    }

    /// Returns the turn's level to its own slot and records it as the next turn's root; never panics.
    #[inline(always)]
    pub(in crate::game) fn rest_root(&mut self, record: LevelRecord) -> ReleaseReport {
        let mut report = ReleaseReport::clean();
        if self.depth != 0 {
            report.fault = Some(RestFault::Registry(
                "a turn ended at non-zero level scope depth",
            ));
            self.depth = 0;
        }
        if self.level_tick_depth.take().is_some() {
            report.fault = report.fault.or(Some(RestFault::Registry(
                "a turn ended with an active level tick scope",
            )));
        }
        if std::mem::take(&mut self.draining_transfers) {
            report.fault = report.fault.or(Some(RestFault::Registry(
                "a turn ended while draining transfers",
            )));
        }
        let Some(turn) = self.turn.take() else {
            report.fault = Some(RestFault::Registry("a turn ended with no turn slot"));
            report.orphan = Some(record);
            return report;
        };
        let matches = self
            .live(turn)
            .is_some_and(|slot| slot.dim == record.common.dim());
        if !matches {
            report.fault = Some(RestFault::Registry("the turn slot holds another level"));
            report.orphan = Some(record);
            return report;
        }
        match self.park_from_turn(turn.index, record) {
            Ok(()) => self.root = Some(turn),
            Err(record) => {
                report.fault = Some(RestFault::Registry("the turn slot is not in turn"));
                report.orphan = Some(record);
            }
        }
        report
    }

    /// Whether `dim`'s slot is the root shell stop left behind.
    #[inline(always)]
    pub(in crate::game) fn is_shell(&self, dim: Dim) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.dim == dim && matches!(slot.state, SlotState::Shell { .. }))
    }

    /// The resting level in `dim`: `None` if absent, in turn, faulted or a shell.
    #[inline(always)]
    pub fn home(&self, dim: Dim) -> Option<&LevelRecord> {
        let id = self.slot(dim)?;
        self.get(id)
    }

    /// The resting level in `dim`, to change.
    #[inline(always)]
    pub fn home_mut(&mut self, dim: Dim) -> Option<&mut LevelRecord> {
        let id = self.slot(dim)?;
        self.get_mut(id)
    }

    /// Whether a level rests in `dim`.
    #[inline(always)]
    pub fn is_home(&self, dim: Dim) -> bool {
        self.home(dim).is_some()
    }

    /// How many levels currently rest at home.
    pub fn home_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.state.is_home())
            .count()
    }

    /// A resting level by its exact dimension identity, without swapping it in.
    pub fn home_of(&self, dimension: &str) -> Option<&LevelRecord> {
        self.iter_home()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| level)
    }

    /// A resting level by its exact dimension identity, to change.
    pub fn home_mut_of(&mut self, dimension: &str) -> Option<&mut LevelRecord> {
        self.iter_home_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| level)
    }

    pub(in crate::game) fn iter_home(&self) -> impl Iterator<Item = (Dim, &LevelRecord)> {
        self.slots.iter().filter_map(|slot| match &slot.state {
            SlotState::Home { record, .. } => Some((slot.dim, record)),
            _ => None,
        })
    }

    /// Every resting level in rank order; `slots` is kept in that order, so this walks it in place.
    pub(in crate::game) fn iter_home_mut(
        &mut self,
    ) -> impl Iterator<Item = (Dim, &mut LevelRecord)> {
        self.slots
            .iter_mut()
            .filter_map(|slot| match &mut slot.state {
                SlotState::Home { record, .. } => Some((slot.dim, record)),
                _ => None,
            })
    }

    /// Whether the slot that holds the turn's boxes is the root shell.
    fn installed_is_shell(&self) -> bool {
        self.turn
            .and_then(|id| self.live(id))
            .is_some_and(|slot| matches!(slot.state, SlotState::Shell { .. }))
    }

    /// The storage lifetime of `dim`'s level, `installed` being the level in place; `None` for a shell or no level.
    pub(in crate::game) fn level_instance(&self, installed: &CommonLevel, dim: Dim) -> Option<u64> {
        if installed.dim() == dim {
            return (!self.installed_is_shell()).then(|| installed.instance_id());
        }
        self.home(dim).map(|level| level.common.instance_id())
    }

    /// `dim`'s level in place or at home, `None` for a shell or no level.
    pub(in crate::game) fn level_common_mut<'a>(
        &'a mut self,
        installed: &'a mut CommonLevel,
        dim: Dim,
    ) -> Option<&'a mut CommonLevel> {
        if installed.dim() == dim {
            return (!self.installed_is_shell()).then_some(installed);
        }
        self.home_mut(dim).map(|level| &mut *level.common)
    }

    /// The storage lifetime `key` names, in place or at home, without entering it; `None` for a shell, gone level, or other lifetime.
    pub(in crate::game) fn physical_level<'a>(
        &'a mut self,
        lp: &'a mut ServerTurn,
        key: LevelKey,
    ) -> Option<PhysicalLevel<'a>> {
        if lp.common.lv.instance_id() == key.instance {
            if self.installed_is_shell() {
                return None;
            }
            return Some(PhysicalLevel {
                level: &mut lp.common.lv,
                server: &mut lp.lv,
            });
        }
        let slot = *self.by_instance.get(&key.instance)?;
        let record = self.get_mut(slot)?;
        Some(PhysicalLevel {
            level: &mut record.common,
            server: &mut record.server,
        })
    }

    /// `physical_level` with the directory and lifetimes beside it, for a store edit that runs no callback.
    pub(in crate::game) fn physical_level_edit<'a>(
        &'a mut self,
        lp: &'a mut ServerTurn,
        key: LevelKey,
    ) -> Option<(PhysicalLevel<'a>, &'a mut ServerDirectory, &'a LevelLives)> {
        if lp.common.lv.instance_id() == key.instance {
            if self.installed_is_shell() {
                return None;
            }
            let level = PhysicalLevel {
                level: &mut lp.common.lv,
                server: &mut lp.lv,
            };
            return Some((level, &mut self.directory, &self.lives));
        }
        let Levels {
            slots,
            positions,
            by_instance,
            directory,
            lives,
            ..
        } = self;
        let id = *by_instance.get(&key.instance)?;
        let position = *positions.get(id.index as usize)? as usize;
        let slot = slots
            .get_mut(position)
            .filter(|slot| slot.state.generation() == id.generation)?;
        let SlotState::Home { record, .. } = &mut slot.state else {
            return None;
        };
        let level = PhysicalLevel {
            level: &mut record.common,
            server: &mut record.server,
        };
        Some((level, directory, lives))
    }

    pub(in crate::game) fn announce(&mut self, dim: Dim) {
        self.order.push(dim);
        self.reorder();
    }

    pub(in crate::game) fn retire_at(&mut self, index: usize) {
        self.order.remove(index);
        self.reorder();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn drop_home_slot_for_test(&mut self, dim: Dim) -> Option<LevelRecord> {
        let id = self.slot(dim)?;
        debug_assert!(self.turn != Some(id), "{} is the level in turn", dim.id());
        self.close(id).ok()
    }

    /// The rest invariants, checked every turn: a slot that breaks one is reported alone, an index that disagrees poisons the registry.
    pub(in crate::game) fn assert_at_rest(&self) -> std::result::Result<(), RestFault> {
        if self.turn.is_some() {
            return Err(RestFault::Registry("a turn ended with an active turn slot"));
        }
        if self.depth != 0 {
            return Err(RestFault::Registry(
                "a turn ended at non-zero level scope depth",
            ));
        }
        if self.level_tick_depth.is_some() {
            return Err(RestFault::Registry(
                "a turn ended with an active level tick scope",
            ));
        }
        if self.draining_transfers {
            return Err(RestFault::Registry("a turn ended while draining transfers"));
        }
        let Some(root) = self.root else {
            return Err(RestFault::Registry(
                "a turn ended without putting its level to rest",
            ));
        };
        let root_rests = self.live(root).is_some_and(|slot| {
            matches!(
                slot.state,
                SlotState::Home { .. }
                    | SlotState::Shell {
                        record: Some(_),
                        ..
                    }
                    | SlotState::Faulted {
                        record: Some(_),
                        ..
                    }
            )
        });
        if !root_rests {
            return Err(RestFault::Registry(
                "the root level is not at rest in its slot",
            ));
        }
        let mut occupied = 0usize;
        let mut previous = 0usize;
        let mut vacant_seen = false;
        for (position, slot) in self.slots.iter().enumerate() {
            if self.positions.get(slot.index as usize) != Some(&(position as u32)) {
                return Err(RestFault::Registry("a slot's position index is stale"));
            }
            let Some(life) = slot.state.life() else {
                vacant_seen = true;
                continue;
            };
            if vacant_seen {
                return Err(RestFault::Registry(
                    "an occupied slot sits after a vacant one",
                ));
            }
            occupied += 1;
            let key = life.key;
            if slot.pins != 0 {
                return Err(RestFault::Slot {
                    key,
                    why: format!("{} scope pins at rest", slot.pins),
                });
            }
            let id = LevelSlotId {
                index: slot.index,
                generation: slot.state.generation(),
            };
            if self.slot_of.get(&slot.dim) != Some(&id) || self.slot(slot.dim) != Some(id) {
                return Err(RestFault::Registry("a dimension's slot index is stale"));
            }
            if self.by_instance.get(&key.instance) != Some(&id) {
                return Err(RestFault::Registry("a lifetime's instance index is stale"));
            }
            match &slot.state {
                SlotState::Vacant { .. } => {}
                SlotState::InTurn { .. } | SlotState::Shell { record: None, .. } => {
                    return Err(RestFault::Registry("a slot is still in turn at rest"));
                }
                SlotState::Home { record, .. }
                | SlotState::Shell {
                    record: Some(record),
                    ..
                }
                | SlotState::Faulted {
                    record: Some(record),
                    ..
                } => {
                    if record.common.dim() != slot.dim
                        || record.common.instance_id() != key.instance
                    {
                        return Err(RestFault::Slot {
                            key,
                            why: format!("the slot holds {}", record.common.dim().id()),
                        });
                    }
                }
                SlotState::Faulted { record: None, .. } => {}
            }
            let rank = self.rank(slot.dim);
            if rank < previous {
                return Err(RestFault::Registry("slots are out of levels order"));
            }
            previous = rank;
        }
        if self.slot_of.len() != occupied || self.by_instance.len() != occupied {
            return Err(RestFault::Registry(
                "a dimension has two slots, or a slot has no index",
            ));
        }
        for dim in [Dim::Overworld, Dim::Nether, Dim::End] {
            if self.slot(dim) != self.slot_of.get(&dim).copied() {
                return Err(RestFault::Registry(
                    "a fast slot index disagrees with slot_of",
                ));
            }
        }
        if self.order.iter().any(|dim| !self.slot_of.contains_key(dim)) {
            return Err(RestFault::Registry("a level is announced but has no slot"));
        }
        Ok(())
    }

    pub(in crate::game::server_side) fn abort_home_generation(&mut self) {
        for (_, level) in self.iter_home_mut() {
            level.server.streaming.abort_generation();
        }
    }

    /// `ServerChunkCache.tick` of levels that `tick` names (resting or in turn): purge `UNKNOWN` tickets when `purge`, then clear FULL lookups.
    pub(in crate::game::server_side) fn tick_parked_chunk_caches(
        &mut self,
        lp: &mut ServerTurn,
        purge: bool,
        tick: impl Fn(Dim) -> bool,
    ) {
        if tick(lp.common.lv.dim()) {
            if purge {
                lp.lv.streaming.purge_unknown_tickets();
            }
            lp.lv.streaming.clear_full_lookups();
        }
        for (dim, level) in self.iter_home_mut() {
            if tick(dim) {
                if purge {
                    level.server.streaming.purge_unknown_tickets();
                }
                level.server.streaming.clear_full_lookups();
            }
        }
    }

    /// `ServerLevel.setChunkForced` on an already open resting level without switching the active level.
    pub(in crate::game::server_side) fn force_parked_chunk(
        &mut self,
        dimension: &str,
        x: i32,
        z: i32,
        forced: bool,
    ) -> Option<bool> {
        let level = self.home_mut_of(dimension)?;
        Some(
            level
                .server
                .streaming
                .set_forced_loaded(&mut level.common.world, x, z, forced),
        )
    }

    pub(in crate::game::server_side) fn install_profession_save_snapshots(
        &self,
        table: Arc<sunrise_sim::mobs::villager::ResolvedProfessions>,
    ) {
        for (_, level) in self.iter_home() {
            level
                .server
                .save
                .0
                .install_profession_snapshot(table.clone());
        }
    }

    pub(in crate::game::server_side) fn install_attachment_codec_context(
        &self,
        codec: sunrise_mod_runtime::attachments::SharedCodecContext,
    ) {
        for (_, level) in self.iter_home() {
            level.server.save.0.install_codec_context(codec.clone());
        }
    }

    /// Whether a resting level's store already admits any of these UUIDs.
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn home_general_holds_any_uuid(
        &self,
        dim: Dim,
        uuids: &[[i32; 4]],
    ) -> bool {
        self.home(dim).is_some_and(|home| {
            uuids.iter().any(|&uuid| {
                home.common
                    .store
                    .by_uuid(sunrise_sim::store::base::uuid_to_u128(uuid))
                    .is_some()
            })
        })
    }

    /// The live entities of a resting level, counted as `Game::entity_count` counts the one in place.
    pub(in crate::game::server_side) fn home_entity_count(&self, dim: Dim) -> Option<usize> {
        self.home(dim).map(|l| l.common.store.live_count())
    }

    pub(in crate::game::server_side) fn home_perf_views(
        &self,
    ) -> impl Iterator<Item = (Dim, &World, EntityCountView<'_>)> {
        self.iter_home()
            .map(|(dim, level)| (dim, &level.common.world, entity_counts(&level.common)))
    }

    /// A resting level's loose entities for `sunrise-report`: items, experience orbs, projectiles, minecarts, and boats.
    pub(in crate::game::server_side) fn home_entity_counts(&self, dim: Dim) -> Option<[usize; 5]> {
        self.home(dim).map(|l| entity_counts(&l.common).loose())
    }
}

/// Build a level record out of line so `open_level` keeps its stack small while `make_streaming` decodes density graphs.
#[inline(never)]
fn new_level_record(
    dim: Dim,
    clock: sunrise_gameplay_common::game::clocks::ClockId,
    world: World,
    streaming: ChunkStreamer,
    locator: Option<Arc<VanillaTerrain>>,
    save: Arc<SaveDir>,
    seed: i64,
    border: sunrise_level::worldborder::WorldBorder,
) -> LevelRecord {
    // Keep this order: the defaults draw thread-local RandomStates.
    let end = EndLevelState::new(locator);
    let block_ticks = Ticks::new(seed as i32);
    let tick_chunks = Default::default();
    let chunk_ticking = Default::default();
    let portal_states = Default::default();
    let hoppers = HashMap::new();
    let persist = Default::default();
    let lid_openers = HashMap::new();
    let lid_opener_entities = Default::default();
    let lan_queues = Default::default();
    let anims = Default::default();
    let raiding = Default::default();
    // Run SculkState's HashSet defaults in order so thread-local RandomState stays aligned.
    let sculk = SculkState::with_level().1;
    let creaking = Default::default();
    let spawn_scratch = Default::default();
    let common = Box::new(CommonLevel::new(
        world,
        dim,
        clock,
        end,
        block_ticks,
        Vec::new(),
        persist,
        border,
    ));
    LevelRecord {
        common,
        server: Box::new(ServerLevel {
            streaming,
            save: ServerShared::new(save),
            tick_chunks,
            chunk_ticking,
            portal_states,
            hoppers,
            lectern_pulses: Vec::new(),
            lid_openers,
            lid_opener_entities,
            lan_events: Vec::new(),
            codec_cache: Default::default(),
            lan_queues,
            hub_level: None,
            anims,
            raiding,
            chunk_spawn_enemies: true,
            sculk,
            creaking,
            spawn_scratch,
            spawn_counts: None,
            fight: Default::default(),
            seen: Default::default(),
            mob_outputs: Default::default(),
            tick_pass: 1,
        }),
    }
}

/// Why closing a parked level failed: `Open` leaves the level as it was, `Closed` only its save, `Busy` ran nothing.
#[derive(Debug)]
pub enum CloseFailure {
    Open(Box<dyn std::error::Error>),
    Closed(Box<dyn std::error::Error>),
    Busy,
}

impl std::fmt::Display for CloseFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open(error) | Self::Closed(error) => error.fmt(f),
            Self::Busy => f.write_str("the level is still held"),
        }
    }
}

impl From<Box<dyn std::error::Error>> for CloseFailure {
    fn from(error: Box<dyn std::error::Error>) -> Self {
        Self::Open(error)
    }
}

impl From<&str> for CloseFailure {
    fn from(error: &str) -> Self {
        Self::Open(error.into())
    }
}

/// Restores a `run_in_level` scope's origin slot on normal exit or unwind.
struct LevelGuard<'s, 'g> {
    game: &'s mut crate::game::ServerGame<'g>,
    lp: &'s mut ServerTurn,
    token: Option<LevelToken>,
}

impl Drop for LevelGuard<'_, '_> {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.game.server.levels.0.swap_out(token, self.lp);
        }
    }
}

/// Restores the level-tick depth an installed `run_level_tick` frame replaced, on normal exit or unwind.
struct LevelTickDepthGuard<'s, 'g> {
    game: &'s mut crate::game::ServerGame<'g>,
    prev: Option<u32>,
}

impl Drop for LevelTickDepthGuard<'_, '_> {
    fn drop(&mut self) {
        self.game.server.levels.0.level_tick_depth = self.prev;
    }
}

/// Ends a lifecycle step's entry ticket on normal exit or unwind.
struct TicketGuard<'s, 'g> {
    game: &'s mut crate::game::ServerGame<'g>,
    previous: Option<(u64, EntryTicket)>,
}

impl Drop for TicketGuard<'_, '_> {
    fn drop(&mut self) {
        self.game.server.levels.0.end_ticket(self.previous.take());
    }
}

/// The one owner of a level lifetime's open, close and stop (§3.3).
pub(in crate::game) struct LevelLifecycle;

impl LevelLifecycle {
    /// Opens the vacant `choice`: registration validated first, hub row staged, setup under the opening ticket, then published or faulted in one callback-free step.
    pub(in crate::game) fn open(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        choice: super::admission::LevelChoice,
    ) -> std::result::Result<LevelId, EnterFailure> {
        game.open_admitted(lp, choice.dim())
    }

    /// The one-way close of a parked level; it never produces a shell.
    #[allow(dead_code)]
    pub(in crate::game) fn close(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        id: LevelId,
    ) -> std::result::Result<(), CloseFailure> {
        game.close_level_then(lp, id, |_| {})
    }
}

/// What the close steps that run callbacks do between hooks and slot removal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CloseMode {
    /// A runtime unload: chunks told, frames settled, departures drained, saved; a failure faults the lifetime and stop finishes it.
    Unload,
    /// Server stop: departures drained under containment, the save only flushes; a failure or panic is kept and the rest still runs.
    Stop,
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".to_owned())
}

impl crate::game::ServerGame<'_> {
    /// A new level record for `dim`, built from the save (`MinecraftServer.createLevels`); it has no hub row yet.
    pub fn open_level(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<LevelRecord> {
        let clock = self.try_clock_of_dim(dim)?;
        let shape = self
            .server
            .level_shapes
            .try_get(dim.id())
            .ok_or_else(|| format!("{} has no level shape", dim.id()))?;
        // A level a mod opened has the seed and generator it asked for.
        let (generate, seed) = match self.runtime_terrain(dim) {
            Some((generate, seed)) => (Some(generate), seed),
            None => (None, self.common.level.seed),
        };
        let biomes = self
            .common
            .world_biomes
            .as_ref()
            .unwrap_or_else(|| self.common.res.biomes());
        let overrides = match &self.server.world_tables.0 {
            Some(tables) => tables.biomes.overrides.clone(),
            None => {
                let base_conditions = self.common.worldgen_base_conditions()?;
                let mut enabled: Vec<_> = self.server.fns.0.enabled_packs_highest_first().collect();
                enabled.reverse();
                let conditions =
                    sunrise_gameplay_common::game::load_conditions::worldgen_load_conditions(
                        &base_conditions,
                        &self.common.options.resources,
                        &enabled,
                    )?;
                super::world_loading::worldgen_overrides_of(&self.server.fns.0.data, &conditions)?.0
            }
        };
        let root = self
            .server
            .session
            .root()
            .map_err(|_| "the world is closed")?;
        let (streaming, save, locator, generator_type) = super::world_loading::make_streaming(
            &self.common.res,
            &self.common.pack,
            &self.common.options,
            &self.server.settings,
            root,
            dim,
            shape,
            seed,
            &self.common.level,
            biomes.clone(),
            &overrides,
            generate,
            lp.lv.save.0.chunk_reports().clone(),
            lp.lv.save.0.save_failure_reporter().clone(),
        )?;
        self.server.session.register_save(save.clone());
        self.bind_chunk_disk_worker(&save, dim);
        self.install_save_codec_context(lp, &save);
        save.install_profession_snapshot(self.stations().professions.clone());
        if let Some(terrain) = &locator {
            terrain.set_mob_maps(self.mob_map_snapshot());
            terrain.set_biome_keys(&self.biome_key_snapshot());
            terrain.set_worldgen_session(self.server.worldgen_publisher.id());
        }
        let mut world =
            sunrise_gameplay_common::game::authoritative_world_for_mods(&self.common.res, seed);
        world.attachments = save.load_attachments();
        world.shape = shape;
        let parameters = self.common.level_data.weather;
        if world.shape.can_have_weather(dim == Dim::End) && parameters.raining {
            world.weather.rain_level.1 = 1.0;
            if parameters.thundering {
                world.weather.thunder_level.1 = 1.0;
            }
        }
        world.generator_type = Some(generator_type);
        world.fast_lava = self.common.dimension_type_of(dim).fast_lava;
        world.infiniburn = Some(self.resolve_level_infiniburn(self.common.dimension_type_of(dim)));
        world.golem_heads = Some(self.resolve_golem_heads());
        let border = self.load_border(dim);
        let mut record =
            new_level_record(dim, clock, world, streaming, locator, save, seed, border);
        record.common.world_flat = self.world_is_flat();
        Ok(record)
    }

    /// Mints `record`'s lifetime and stages its hub row under that exact witness; a refused row retires the lifetime.
    fn mint_and_stage(
        &mut self,
        record: LevelRecord,
        phase: LifePhase,
    ) -> Result<(Minted, Option<sunrise_sim::lan::hub::levels::HubLevelId>)> {
        let mut minted = self
            .server
            .levels
            .0
            .mint(record, phase)
            .map_err(|refused| refused.why())?;
        let lifetime = minted.lifetime();
        match self.stage_hub_row(&mut minted.record, lifetime) {
            Ok(row) => Ok((minted, row)),
            Err(error) => {
                drop(self.server.levels.0.forget_minted(minted));
                Err(error)
            }
        }
    }

    /// Stages `record`'s hub row for the registry-minted `lifetime`: views, tracking and joins skip it until it is committed.
    fn stage_hub_row(
        &mut self,
        record: &mut LevelRecord,
        lifetime: LevelLifetime,
    ) -> Result<Option<sunrise_sim::lan::hub::levels::HubLevelId>> {
        let Some(host) = self.server.lan.as_mut() else {
            return Ok(None);
        };
        let dim = record.common.dim();
        let declared = self
            .common
            .dimension_type_of(dim)
            .default_clock
            .as_deref()
            .is_some_and(|name| !name.is_empty());
        let binding = declared.then(|| record.common.clock());
        let seed = Self::clock_seed(
            host.hub.identity(),
            host.hub.sync_generation(),
            &self.common,
        );
        let row = host
            .hub
            .stage_row(lifetime.key, lifetime.instance, seed, binding)
            .map_err(|why| format!("{} cannot be registered: {why:?}", dim.id()))?;
        record.server.set_hub_level(Some(row));
        Ok(Some(row))
    }

    /// Retires a staged hub row that will never publish; callback-free.
    fn quarantine_hub_row(&mut self, row: Option<sunrise_sim::lan::hub::levels::HubLevelId>) {
        if let (Some(row), Some(host)) = (row, self.server.lan.as_mut())
            && let Err(why) = host.hub.quarantine_row(row)
        {
            log::error!("a staged level row was not quarantined: {why:?}");
        }
    }

    /// Publishes a staged hub row; callback-free.
    fn commit_hub_row(
        &mut self,
        row: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
    ) -> std::result::Result<(), String> {
        if let (Some(row), Some(host)) = (row, self.server.lan.as_mut())
            && let Err(why) = host.hub.commit_row(row)
        {
            let msg = format!("a staged level row did not publish: {why:?}");
            log::error!("{msg}");
            return Err(msg);
        }
        Ok(())
    }

    /// One callback-free step: the hub row commits first, then the lifetime goes live and its load counts as published.
    fn publish_open(
        &mut self,
        life: &LevelLife,
        row: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
    ) -> std::result::Result<(), String> {
        self.commit_hub_row(row)?;
        life.set_phase(LifePhase::Live);
        life.add_progress(CloseProgress::LOAD_PUBLISHED);
        Ok(())
    }

    /// One callback-free step: the lifetime faults and its hub row is quarantined, never visible.
    fn fault_open(
        &mut self,
        key: LevelKey,
        row: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
        error: String,
    ) {
        self.server
            .levels
            .0
            .mark_faulted(key, SlotFault::OpenSetup(error));
        self.quarantine_hub_row(row);
    }

    /// Every loaded server level in `MinecraftServer.levels` creation order.
    pub(in crate::game) fn loaded_level_order(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<Dim> {
        self.level_creation_order(lp).into_owned()
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(unused_variables))]
    fn level_creation_order(&self, lp: &crate::game::server_side::ServerTurn) -> Cow<'_, [Dim]> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let levels = &self.server.levels.0;
            let shell_present = levels.is_shell(lp.common.lv.dim());
            if levels.order.len() != levels.home_count() + 1 - usize::from(shell_present) {
                // Isolated Game fixtures can populate level storage without running createLevels.
                let mut dims = levels.order.clone();
                let mut unannounced: Vec<_> = std::iter::once(lp.common.lv.dim())
                    .chain(levels.iter_home().map(|(dim, _)| dim))
                    .filter(|dim| !levels.is_shell(*dim) && !dims.contains(dim))
                    .collect();
                unannounced.sort_by_key(|dim| dim_fallback_key(*dim));
                dims.extend(unannounced);
                return Cow::Owned(dims);
            }
        }
        Cow::Borrowed(&self.server.levels.0.order)
    }

    /// Open configured levels in registry order before restoring their saved tickets.
    pub fn open_configured_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        configured: &[Dim],
    ) -> Result<()> {
        if self.common.options.execution_role.is_client() {
            return Ok(());
        }
        let starting_dim = lp.common.lv.dim();
        // Keep a pre-built non-Overworld starting level out of the slab until its registry turn.
        let mut starting_level = if starting_dim != Dim::Overworld {
            let overworld = self.open_level(lp, Dim::Overworld)?;
            let (overworld, row) = self.mint_and_stage(overworld, LifePhase::Live)?;
            if let Err(why) = self.commit_hub_row(row) {
                self.quarantine_hub_row(row);
                return Err(why.into());
            }
            let stashed = self.server.levels.0.replace_turn_slot(lp, overworld);
            self.share_spawn_conditions(lp);
            lp.lv.streaming.radius =
                sunrise_gameplay_common::game::streaming_radius::streaming_radius_for(
                    self.server.settings.render_distance,
                    None,
                );
            self.read_raids(lp);
            Some(stashed)
        } else {
            None
        };
        self.native_level_opened(lp, Dim::Overworld);
        self.initialize_overworld_spawn(lp)?;
        for (index, _) in configured.iter().enumerate() {
            let Some(choice) = super::admission::LevelChoice::configured(
                configured,
                index,
                super::admission::ConfigUse::Startup,
            ) else {
                continue;
            };
            let dim = choice.dim();
            if dim == Dim::Overworld {
                continue;
            }
            if dim == starting_dim
                && let Some(level) = starting_level.take()
            {
                let (slot, _) = self
                    .server
                    .levels
                    .0
                    .insert_minted(level)
                    .map_err(|refused| refused.why())?;
                self.server.levels.0.retarget(slot, lp);
                self.share_spawn_conditions(lp);
            } else {
                let level = self.open_level(lp, dim)?;
                let (level, row) = self.mint_and_stage(level, LifePhase::Live)?;
                let slot = match self.server.levels.0.insert_minted(level) {
                    Ok((slot, _)) => slot,
                    Err(refused) => {
                        self.quarantine_hub_row(row);
                        return Err(refused.why().into());
                    }
                };
                if let Err(why) = self.commit_hub_row(row) {
                    self.quarantine_hub_row(row);
                    return Err(why.into());
                }
                self.server.levels.0.retarget(slot, lp);
                self.share_spawn_conditions(lp);
                lp.lv.streaming.radius =
                    sunrise_gameplay_common::game::streaming_radius::streaming_radius_for(
                        self.server.settings.render_distance,
                        None,
                    );
                self.read_raids(lp);
            }
            self.native_level_opened(lp, dim);
        }
        let root = LevelId::loaded(lp, self, Dim::Overworld).ok_or("the Overworld is not open")?;
        self.set_root_level(lp, root)
            .map_err(|why| format!("could not hold the Overworld: {why}"))?;
        Ok(())
    }

    pub(in crate::game) fn update_mob_spawning_flags(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        use sunrise_game_data::gamerules::vanilla::{SPAWN_MOBS, SPAWN_MONSTERS};

        let rules = &self.common.ui.rules;
        let spawn_enemies = rules.bool_at(SPAWN_MOBS) && rules.bool_at(SPAWN_MONSTERS);
        lp.lv.chunk_spawn_enemies = spawn_enemies;
        for (_, level) in self.server.levels.0.iter_home_mut() {
            level.server.chunk_spawn_enemies = spawn_enemies;
        }
    }

    /// Restore saved tickets for all published levels and wait for their chunks before the first tick.
    pub fn prepare_levels(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        if self.common.options.execution_role.is_client() {
            return Ok(());
        }
        let dims = self.loaded_level_order(lp);
        for &dim in &dims {
            let id = LevelId::loaded(lp, self, dim).ok_or(NotEntered::Stale)?;
            self.run_in_level(lp, id, |g, lp| {
                Self::load_saved_level_tickets(
                    &lp.lv.save.0,
                    &mut lp.lv.streaming,
                    &mut lp.lv.chunk_ticking.tickets,
                );
                g.validate_mod_chunk_tickets(lp, dim);
            })?;
        }
        self.server.startup_ticket_restore_pending = false;
        let deadline = Instant::now() + Duration::from_secs(600);
        for dim in dims {
            let id = LevelId::loaded(lp, self, dim).ok_or(NotEntered::Stale)?;
            self.run_in_level(lp, id, |g, lp| {
                g.wait_for_ticket_chunks(lp, deadline);
            })?;
        }
        self.update_mob_spawning_flags(lp);
        Ok(())
    }

    /// `TicketStorage.activateAllDeactivatedTickets`: restore portal and
    /// command tickets, and stage mod tickets for their controllers to validate.
    fn load_saved_level_tickets(
        save: &SaveDir,
        streaming: &mut ChunkStreamer,
        tickets: &mut ChunkTickets,
    ) {
        tickets.restore_portal(save.load_portal_tickets());
        streaming.load_forced(
            save.load_forced_chunks(),
            save.load_mod_tickets(mod_api::__private::game::ticket_controller_slot_by_id),
        );
    }

    /// A level opened after startup restores saved command and portal tickets at once; mod tickets validate after `level_load`.
    pub fn open_runtime_level(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<LevelRecord> {
        let mut level = self.open_level(lp, dim)?;
        Self::load_saved_level_tickets(
            &level.server.save.0,
            &mut level.server.streaming,
            &mut level.server.chunk_ticking.tickets,
        );
        Ok(level)
    }

    /// Stream the level in place until each chunk its tickets make block
    /// ticking is a ticking chunk (lit, with its neighbours loaded).
    pub(in crate::game::server_side) fn wait_for_ticket_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        deadline: Instant,
    ) {
        // Forced chunks are checked two chunks out (their ticket block ticks one).
        // A `PORTAL` ticket's chunks are streamed as an area of their own (the
        // network tick does it, which hasn't run yet), whose chunks out to its
        // radius can become ticking chunks: those are waited for.
        let portal = self.portal_ticket_areas(lp);
        for area in &portal {
            if !lp.lv.streaming.extra.contains(area) {
                lp.lv.streaming.extra.push(*area);
            }
        }
        loop {
            self.update_chunk_tickets(lp);
            let levels = lp.lv.chunk_ticking.tickets.levels();
            let streaming = &lp.lv.streaming;
            let ready = streaming
                .forced
                .iter()
                .map(|&c| (c, 2))
                .chain(portal.iter().copied())
                .all(|((cx, cz), reach)| {
                    (cz - reach..=cz + reach).all(|z| {
                        (cx - reach..=cx + reach).all(|x| {
                            !levels.loaded_ticking(x, z)
                                || super::ticking_chunk(&lp.common.lv.world, x, z)
                        })
                    })
                });
            if ready {
                return;
            }
            if Instant::now() >= deadline {
                log::warn!("Sunrise: the chunks of the saved tickets did not load");
                return;
            }
            self.server_update_world(lp);
            lp.lv.streaming.wait(Duration::from_millis(5));
        }
    }

    /// The clock a level of `dim` follows: its dimension type's default clock, or a refusal for a clock the layout lacks.
    pub(in crate::game) fn try_clock_of_dim(
        &self,
        dim: Dim,
    ) -> Result<sunrise_gameplay_common::game::clocks::ClockId> {
        let default = self.common.dimension_type_of(dim).default_clock.clone();
        self.common
            .ui
            .clocks
            .clock_for(default.as_deref())
            .map_err(|_| format!("{} follows a clock the world does not have", dim.id()).into())
    }

    /// The hub clock sync's inputs for the level in place (T1 #4).
    fn clock_sync_mark(&self, lp: &ServerTurn) -> ClockSyncMark {
        ClockSyncMark {
            level: LevelKey::of(&lp.common.lv),
            clocks: self.common.ui.clocks.epoch(),
            advancing: self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_TIME),
            wire: self
                .server
                .lan
                .as_ref()
                .map(|host| host.hub.sync_generation()),
        }
    }

    /// Shared scope body for the exact entries; callers ran `LevelLocator::check` first.
    fn run_in_slot<R>(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> std::result::Result<R, NotEntered> {
        let token = self.server.levels.0.begin(slot)?;
        self.server.levels.0.swap_in(&token, lp);
        let guard = LevelGuard {
            game: self,
            lp,
            token: Some(token),
        };
        let value = f(&mut *guard.game, &mut *guard.lp);
        drop(guard);
        Ok(value)
    }

    /// The installed level as the active level-tick frame, at the current depth.
    fn run_installed_level_tick<R>(
        &mut self,
        lp: &mut ServerTurn,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> R {
        let levels = &mut self.server.levels.0;
        let prev = levels.level_tick_depth;
        levels.level_tick_depth = Some(levels.depth);
        let guard = LevelTickDepthGuard { game: self, prev };
        let value = f(&mut *guard.game, lp);
        drop(guard);
        value
    }

    /// `run_in_slot` whose entered frame is the active level-tick frame.
    fn run_in_slot_level_tick<R>(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> std::result::Result<R, NotEntered> {
        let mut token = self.server.levels.0.begin(slot)?;
        token.as_level_tick = true;
        self.server.levels.0.swap_in(&token, lp);
        let guard = LevelGuard {
            game: self,
            lp,
            token: Some(token),
        };
        let value = f(&mut *guard.game, &mut *guard.lp);
        drop(guard);
        Ok(value)
    }

    /// The hooks a newly opened level runs once, with it as the turn's level.
    fn level_opened(&mut self, lp: &mut ServerTurn, dim: Dim) {
        self.share_spawn_conditions(lp);
        lp.lv.streaming.radius =
            sunrise_gameplay_common::game::streaming_radius::streaming_radius_for(
                self.server.settings.render_distance,
                None,
            );
        // ServerLevel's constructor reads the level's raids.
        self.read_raids(lp);
        self.native_level_opened(lp, dim);
        self.validate_mod_chunk_tickets(lp, dim);
    }

    /// The one creation path: a live level is returned, a vacant one opened, anything else refused.
    pub(in crate::game) fn admit_level(
        &mut self,
        lp: &mut ServerTurn,
        choice: super::admission::LevelChoice,
    ) -> std::result::Result<LevelId, EnterFailure> {
        match self.admit_existing(lp, choice.dim())? {
            Some(id) => Ok(id),
            None => LevelLifecycle::open(self, lp, choice),
        }
    }

    /// The registry half of admission: `Some` for a live level, `None` for a vacant `dim`, or why it is refused.
    fn admit_existing(
        &self,
        lp: &ServerTurn,
        dim: Dim,
    ) -> std::result::Result<Option<LevelId>, NotEntered> {
        if self.common.options.execution_role.is_client() {
            return Err(NotEntered::ClientRole);
        }
        let levels = &self.server.levels.0;
        if levels.poisoned.is_some() {
            return Err(NotEntered::Poisoned);
        }
        if !levels.holds_turn(lp) {
            return Err(NotEntered::Stale);
        }
        let Some(slot) = levels.slot(dim).and_then(|id| levels.live(id)) else {
            return Ok(None);
        };
        match &slot.state {
            SlotState::Vacant { .. } => Ok(None),
            SlotState::Shell { .. } => Err(NotEntered::ShellLevel),
            SlotState::Faulted { .. } => Err(NotEntered::Faulted),
            SlotState::Home { life, .. } | SlotState::InTurn { life, .. } => {
                levels.admits(life)?;
                LevelId::loaded(lp, self, dim)
                    .map(Some)
                    .ok_or(NotEntered::Stale)
            }
        }
    }

    /// `LevelLifecycle::open` for a dimension whose slot is vacant.
    pub(in crate::game) fn open_admitted(
        &mut self,
        lp: &mut ServerTurn,
        dim: Dim,
    ) -> std::result::Result<LevelId, EnterFailure> {
        if self.admit_existing(lp, dim)?.is_some() {
            return Err(EnterFailure::Refused(NotEntered::Stale));
        }
        let record = self
            .open_runtime_level(lp, dim)
            .map_err(EnterFailure::Open)?;
        let (minted, row) = self
            .mint_and_stage(record, LifePhase::Opening)
            .map_err(EnterFailure::Open)?;
        let (slot, life) = match self.server.levels.0.insert_minted(minted) {
            Ok(inserted) => inserted,
            Err(refused) => {
                let why = refused.why();
                drop(refused);
                self.quarantine_hub_row(row);
                return Err(EnterFailure::Open(why.into()));
            }
        };
        let key = life.key;
        let previous = self
            .server
            .levels
            .0
            .grant_ticket(key.instance, EntryTicket::Opening);
        let setup = {
            let ticket = TicketGuard {
                game: self,
                previous,
            };
            let game = &mut *ticket.game;
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                game.run_in_slot(lp, slot, |g, lp| g.level_opened(lp, dim))
            }))
        };
        match setup {
            Ok(Ok(())) => {
                if let Err(why) = self.publish_open(&life, row) {
                    self.fault_open(key, row, why);
                    return Err(EnterFailure::Refused(NotEntered::Faulted));
                }
                LevelId::loaded(lp, self, dim).ok_or(EnterFailure::Refused(NotEntered::Stale))
            }
            Ok(Err(why)) => {
                self.fault_open(key, row, why.to_string());
                Err(EnterFailure::Refused(why))
            }
            Err(payload) => {
                self.fault_open(key, row, panic_text(payload.as_ref()));
                std::panic::resume_unwind(payload)
            }
        }
    }

    /// Fixtures: the level `choice` names, admitted or opened; any refusal fails the test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_admit(
        &mut self,
        lp: &mut ServerTurn,
        choice: super::admission::LevelChoice,
    ) -> LevelId {
        let dim = choice.dim();
        self.admit_level(lp, choice)
            .unwrap_or_else(|why| panic!("fixture level {} not admitted: {why}", dim.id()))
    }

    /// Fixtures: admits `dim` through `LevelChoice::fixture(dim)`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_admit_dim(&mut self, lp: &mut ServerTurn, dim: Dim) -> LevelId {
        self.test_admit(lp, super::admission::LevelChoice::fixture(dim))
    }

    /// Fixtures: closes the parked level `id` through the lifecycle.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_close(
        &mut self,
        lp: &mut ServerTurn,
        id: LevelId,
    ) -> std::result::Result<(), CloseFailure> {
        LevelLifecycle::close(self, lp, id)
    }

    /// Fixtures: evicts the parked root shell at depth 0, retiring its save.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_evict_shell(&mut self) -> std::result::Result<bool, CloseFailure> {
        self.evict_shell()
    }

    /// Drops the parked root shell's record and retires its save; false when there is none.
    pub(in crate::game) fn evict_shell(&mut self) -> std::result::Result<bool, CloseFailure> {
        let Some(record) = self
            .server
            .levels
            .0
            .evict_shell()
            .map_err(|Busy| CloseFailure::Busy)?
        else {
            return Ok(false);
        };
        let save = record.server.save.0.clone();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(record))).err();
        let retired = self.server.session.retire_save(&save);
        if let Some(payload) = unwound {
            std::panic::resume_unwind(payload);
        }
        retired.map_err(|why| CloseFailure::Closed(why.to_string().into()))?;
        Ok(true)
    }

    /// Depth 0 only: the outermost turn's level becomes `id`; a shell the root leaves is evicted.
    pub(in crate::game) fn set_root_level(
        &mut self,
        lp: &mut ServerTurn,
        id: LevelId,
    ) -> std::result::Result<(), NotEntered> {
        if self.server.levels.0.depth != 0 {
            debug_assert_eq!(
                self.server.levels.0.depth, 0,
                "set_root_level called inside a level scope"
            );
            return Err(NotEntered::Stale);
        }
        if self.common.options.execution_role.is_client() {
            return Err(NotEntered::ClientRole);
        }
        match level_entry::LevelLocator::check(&self.server.levels.0, lp, id)? {
            level_entry::Located::Installed => {
                debug_assert_eq!(self.server.levels.0.turn, Some(id.slot));
                self.server.levels.0.root = Some(id.slot);
            }
            level_entry::Located::Home(slot) => {
                self.server.levels.0.retarget(slot, lp);
                if let Err(why) = self.evict_shell() {
                    log::error!("the closed level did not retire: {why}");
                }
            }
        }
        Ok(())
    }

    /// Fixtures: make `dim` the root level at depth 0, admitting it; a no-op on a client.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_root_dim(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<()> {
        if self.common.options.execution_role.is_client() {
            return Ok(());
        }
        let id = self.test_admit(lp, super::admission::LevelChoice::fixture(dim));
        self.set_root_level(lp, id)?;
        Ok(())
    }

    pub fn tick_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        paused: bool,
    ) -> Result<()> {
        let rng_tick = crate::rng_count::begin_tick();
        let holding = sunrise_sim::lan::Holding::start();
        let result = self.tick_server_body(lp, paused);
        if self.server.lan.is_some() {
            sunrise_level::spans::time("lan_handoff", || drop(holding));
        } else {
            drop(holding);
        }
        self.assert_at_rest(lp);
        if result.is_ok() {
            rng_tick.publish();
        }
        result
    }

    fn tick_server_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        paused: bool,
    ) -> Result<()> {
        #[cfg(feature = "net-trace")]
        if let Some(host) = self.server.lan.as_ref() {
            host.hub
                .lan
                .shared
                .set_capture_tick(self.common.level_data.game_time);
        }
        // A panic something caught left a game that carried on: its record ends with the tick.
        self.server.players.clear_faults();
        // `tickRateManager.tick()` once per server tick, before any level
        // (each `ServerLevel.tick` only reads `runsNormally`), and the native
        // `ServerTickStart` before that level work (NeoForge's
        // `ServerTickEvent.Pre`). A paused pass and a held server tick nothing.
        let running = if !paused && !self.server.hold_server {
            self.common.clock.check_sprint_completion();
            if let Some(report) = self.common.clock.take_sprint_report() {
                // ServerTickRateManager.finishTickSprint: the server's sendSuccess.
                self.server.console_broadcast = Some(true);
                self.sprint_report(lp, &report);
                self.server.console_broadcast = None;
                self.send_admin_feedback();
                self.server.admin_feedback.clear();
                // Then onTickRateChanged, its mods outside the server's broadcast.
                self.on_tick_rate_changed(lp);
            }
            Some(self.common.clock.tick_world_runs())
        } else {
            None
        };
        let server = self.server.serving.is_some() || self.common.options.dedicated.is_some();
        if server {
            self.run_requested_saves(lp);
        }
        // A config edited while the server is paused (empty) still reloads.
        // The parts outside every level get spans of their own, so that a slow
        // tick's line and `sunrise-report` say when a mod's tick hook took it.
        if server {
            let _span = sunrise_level::spans::guard("mod_configs_poll");
            self.native_configs_poll(lp);
        }
        if let Some(running) = running
            && server
        {
            let _span = sunrise_level::spans::guard("mods_server_tick_start");
            self.native_lifecycle_server_tick_start(lp, running);
        }
        self.sync_local_player_ticket_seat(lp);
        if self.server.lan.is_some() {
            let ingress_dim = self
                .level_creation_order(lp)
                .first()
                .copied()
                .unwrap_or_else(|| lp.common.lv.dim());
            if let Some(id) = LevelId::loaded(lp, self, ingress_dim) {
                let _ = self.run_in_level(lp, id, |g, lp| {
                    sunrise_level::spans::time("tick_lan_ingress", || g.tick_lan_ingress(lp));
                });
            } else {
                sunrise_level::spans::time("tick_lan_ingress", || self.tick_lan_ingress(lp));
            }
        }
        if running == Some(true) {
            span("tick_functions", || self.tick_functions(lp));
        }
        let observe_level = running.is_some()
            && (self.server.serving.is_some() || self.common.options.dedicated.is_some());
        let mut dimensions = std::mem::take(&mut self.server.levels.0.tick_dimensions);
        dimensions.clear();
        dimensions.extend_from_slice(&self.level_creation_order(lp));
        let mut order = std::mem::take(&mut self.server.levels.0.tick_order);
        self.select_tick_levels(lp, &mut order);
        let n = order.len();
        let mut result = Ok(());
        for phase in server_tick_phases(&dimensions, &order) {
            if let ServerTickPhase::IdleLevel(dim) = phase {
                if let Some(runs) = running {
                    self.count_fight_empty_time(lp, dim, runs);
                }
                if running == Some(true) {
                    self.tick_level_environment(lp, dim);
                    // ServerLevel.tick: the fight still ticks while `emptyTime < 300`.
                    self.tick_idle_fight(lp, dim);
                }
                continue;
            }
            let ServerTickPhase::Level(k, dim) = phase else {
                if running.is_some() && self.server.lan.is_some() {
                    result = sunrise_level::spans::time("lan_guest_connections", || {
                        crate::rng_count::in_consumer(
                            crate::rng_count::Consumer::LanGuestConnections,
                            || self.tick_guest_connections(lp, true),
                        )
                    });
                    if result.is_ok()
                        && let Some(host) = self.server.lan.as_mut()
                    {
                        sunrise_level::spans::time("lan_end_tick", || host.hub.end_tick());
                    }
                }
                break;
            };
            // Each level's share of the tick (the first one also reads the network and runs the
            // tick's shared parts): `sunrise-report`'s `level_*` spans.
            sunrise_threads::work::set_dim(match dim {
                Dim::Overworld => 1,
                Dim::Nether => 2,
                Dim::End => 3,
                Dim::Extra(_) => 0,
            });
            let _level_span = sunrise_level::spans::guard(match dim {
                Dim::Overworld => "level_overworld",
                Dim::Nether => "level_the_nether",
                Dim::End => "level_the_end",
                Dim::Extra(_) => "level_extra",
            });
            let Some(id) = LevelId::loaded(lp, self, dim) else {
                result = Err(format!("{} is not open", dim.id()).into());
                break;
            };
            let pass = self.run_level_tick(lp, id, |g, lp| -> Result<()> {
                g.share_spawn_conditions(lp);
                let mark = g.clock_sync_mark(lp);
                if g.server.levels.0.clock_synced != Some(mark) {
                    g.sync_hub_clocks(lp);
                    g.server.levels.0.clock_synced = Some(mark);
                }
                if let Some(runs) = running {
                    g.count_fight_empty_time(lp, dim, runs);
                }
                g.server.level_pass = Pass {
                    first: k == 0,
                    last: k + 1 == n,
                    running,
                };
                if observe_level && let Some(level) = g.level(lp, dim.id()) {
                    g.native_level_tick_pre(lp, level);
                }
                // ServerChunkCache.tick's purge, before the update that may unload the columns.
                if running == Some(true) {
                    lp.lv.streaming.purge_unknown_tickets();
                }
                sunrise_level::spans::time("dedicated_streaming", || {
                    g.update_dedicated_streaming(lp);
                });
                g.tick_spawn_tickets(lp, running == Some(true), true);
                sunrise_level::spans::time("update_world", || g.server_update_world(lp));
                // The end of ServerChunkCache.tick, after its unloads: `clearCache`.
                if running.is_some() {
                    lp.lv.streaming.clear_full_lookups();
                }
                let tick_span = sunrise_level::spans::guard("level_tick");
                // This level's moving colliders, solid to its movers for this tick only.
                let colliders = g.placed_moving_colliders(lp);
                let parts = g.common.collision_parts(&lp.common);
                let history = g
                    .collider_history(lp, &colliders)
                    .map(sunrise_world::moving_colliders::HistoryScope::enter);
                let tick_result = {
                    let _scope = sunrise_world::moving_colliders::Scope::enter_level(
                        g.collider_level(lp),
                        colliders.clone(),
                    );
                    sunrise_sim::block_contact::in_level(
                        g.common.tick,
                        (g.server.serving.is_some() || g.common.options.dedicated.is_some())
                            .then_some(dim.id()),
                        || {
                            if paused {
                                g.tick_lan(lp, true);
                                Ok(())
                            } else if k == 0 {
                                g.tick_server_first(lp, running.unwrap_or(false))
                            } else {
                                let running =
                                    running.unwrap_or_else(|| g.common.clock.world_runs());
                                if running {
                                    g.tick_level_environment(lp, dim);
                                }
                                // ClientLevel.tick: the sky flash fades in a frozen level too.
                                g.tick_weather_effects();
                                g.tick_world(lp, running)
                            }
                        },
                    )
                };
                drop(history);
                // Then the bodies standing on a collider that moved are carried with it.
                if tick_result.is_ok() && !paused {
                    sunrise_sim::block_contact::in_level(
                        g.common.tick,
                        (g.server.serving.is_some() || g.common.options.dedicated.is_some())
                            .then_some(dim.id()),
                        || g.carry_pass(lp, &colliders),
                    );
                }
                drop(parts);
                drop(tick_span);
                g.drain_entity_inside(lp);
                tick_result?;
                if observe_level && let Some(level) = g.level(lp, dim.id()) {
                    g.native_level_tick_post(lp, level);
                }
                #[cfg(feature = "state-digest")]
                g.state_digest_tick(lp, dim, running);
                sunrise_level::spans::time("server_debug", || g.publish_server_debug(lp, dim));
                // An entity that crossed into an earlier level lands before the tick ends (`addDuringTeleport`).
                if running == Some(true) {
                    let _span = sunrise_level::spans::guard("late_portal_arrivals");
                    g.land_arrivals_in_earlier_levels(lp, &order[..k]);
                }
                Ok(())
            });
            match pass {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    result = Err(e);
                    break;
                }
                Err(why) => {
                    result = Err(why.into());
                    break;
                }
            }
        }
        // Vanilla ticks the chunk source of every level, ticked here or not.
        if running.is_some() {
            self.server
                .levels
                .0
                .tick_parked_chunk_caches(lp, running == Some(true), |dim| !order.contains(&dim));
        }
        // Levels held only by loading tickets: stream them without running the world tick.
        if result.is_ok() {
            result = self.run_view_passes(lp, &order, running == Some(true));
        }
        if result.is_ok() {
            self.update_parked_light(lp, &order);
        }
        self.server.levels.0.tick_order = order;
        self.server.levels.0.tick_dimensions = dimensions;
        self.server.level_pass = Pass::default();
        if result.is_err() {
            self.common.native_lifecycle.cancel_server_tick();
        }
        result?;
        // The levels mods asked to open or close: now that no level is in the middle of a tick.
        self.apply_runtime_levels(lp);
        let evicted = if should_run_idle_maintenance(paused) {
            let _span = sunrise_level::spans::guard("evict_idle_levels");
            self.evict_idle_levels(lp)
        } else {
            Ok(())
        };
        if let Err(error) = evicted {
            self.common.native_lifecycle.cancel_server_tick();
            return Err(error);
        }
        // `ServerTickEnd`: an errored tick or an idle eviction failure (at
        // the `?` above) never reaches this site.
        {
            let _span = sunrise_level::spans::guard("mods_server_tick_end");
            self.native_lifecycle_server_tick_end(lp, paused);
        }
        Ok(())
    }

    /// `tick_server` as a server thread runs it, timed whenever spans are on.
    pub(in crate::game::server_side) fn tick_server_timed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        paused: bool,
    ) -> Result<()> {
        self.tick_server_spans(lp, paused, |_| {}).map(|_| ())
    }

    /// Return the time in `tick_server` itself, and hand its detailed timing to `record`
    /// while spans are on. The recording and thread-work bookkeeping are outside that time.
    pub fn tick_server_spans(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<Duration> {
        let started = Instant::now();
        sunrise_threads::work::tick_start();
        let result = self.tick_server_recorded(lp, paused, record);
        sunrise_threads::work::tick_end(started.elapsed().as_nanos() as u64);
        result
    }

    fn tick_server_recorded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<Duration> {
        if self.common.options.spikes.is_none() && !sunrise_level::spans::recording_here() {
            let started = Instant::now();
            self.tick_server(lp, paused)?;
            return Ok(started.elapsed());
        }
        // Discard between-tick work (such as the chunk pump) before timing this tick.
        sunrise_level::spans::take_raw();
        let cpu = sunrise_level::spans::thread_cpu();
        let started = Instant::now();
        let result = self.tick_server(lp, paused);
        let method = started.elapsed();
        let wall = method.as_secs_f32() * 1000.0;
        let cpu = sunrise_level::spans::thread_cpu()
            .zip(cpu)
            .map(|(end, start)| end.saturating_sub(start).as_secs_f32() * 1000.0);
        // Taken every tick: nothing else takes this thread's spans.
        let raw = sunrise_level::spans::take_raw();
        // The spans go to the slow ring; whose packets or events took the tick stays in the owner's log.
        let notes = sunrise_level::spans::take_notes();
        if let Some(threshold) = self.common.options.spikes
            && wall > threshold
            && !notes.is_empty()
        {
            log::info!(
                "Sunrise: {} ms tick was busy with: {}",
                sunrise_core::java_number::format_fixed(f64::from(wall), 1),
                slowest_steps(&notes)
            );
        }
        record(TickTiming {
            wall_ms: wall,
            cpu_ms: cpu,
            raw,
        });
        result.map(|()| method)
    }

    /// The end of `MinecraftServer.runServer`'s loop for a server thread:
    /// the next tick starts one tick length after this one, or straight away
    /// while the sprint runs (`checkShouldSprintThisTick`). A server more
    /// than two seconds behind skips the ticks it missed: that returns how far
    /// behind it was, for the overload warning, and how long the thread blocked on
    /// workers or slept (`MinecraftServer.waitForTasks`'s idle time).
    pub(in crate::game::server_side) fn wait_for_next_server_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        next: &mut Instant,
        paused: bool,
    ) -> (Option<Duration>, Duration) {
        self.wait_for_next_server_tick_with::<false>(lp, next, paused)
    }

    pub(in crate::game::server_side) fn wait_for_next_server_tick_with<const CAPTURE_PUMP: bool>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        next: &mut Instant,
        paused: bool,
    ) -> (Option<Duration>, Duration) {
        let now = Instant::now();
        let mut idle = Duration::ZERO;
        if !paused && self.common.clock.sprinting() {
            *next = now;
            return (None, idle);
        }
        *next += self.common.clock.tick_duration();
        if *next > now {
            // The chunks loading (the players', force-loaded ones, a `/pregen` task) keep the workers fed until the next tick.
            idle = self.pump_chunks::<CAPTURE_PUMP>(lp, *next, paused)
                + self.wait_until_next_tick_idle(lp, *next);
        } else if now - *next > Duration::from_secs(2) {
            let behind = now - *next;
            *next = now;
            return (Some(behind), idle);
        }
        (None, idle)
    }

    fn wait_until_next_tick_idle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        next: Instant,
    ) -> Duration {
        let mut idle = Duration::ZERO;
        // Integrated servers also service window `OwnerRequest`s while idle between ticks.
        loop {
            let now = Instant::now();
            if now >= next {
                break;
            }
            let remaining = next - now;
            let received = match &self.server.serving {
                Some(serving) => {
                    if serving
                        .flags
                        .stop
                        .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        break;
                    }
                    serving.tasks.recv_timeout(remaining)
                }
                None => {
                    std::thread::sleep(remaining);
                    idle += now.elapsed();
                    break;
                }
            };
            match received {
                Ok(request) => {
                    idle += now.elapsed();
                    self.serve_owner_request(lp, request);
                    self.apply_publish(lp);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    idle += now.elapsed();
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let now2 = Instant::now();
                    if next > now2 {
                        std::thread::sleep(next - now2);
                    }
                    idle += now.elapsed();
                    break;
                }
            }
        }
        idle
    }

    /// The levels this server tick runs, in `MinecraftServer.levels` order
    /// (the Overworld, the Nether, the End): every level with a player in
    /// it, forced chunks or a `/pregen` task, or the Overworld while idle.
    fn select_tick_levels(&self, lp: &crate::game::server_side::ServerTurn, dims: &mut Vec<Dim>) {
        dims.clear();
        let order = self.level_creation_order(lp);
        dims.extend(
            order
                .iter()
                .copied()
                .filter(|&dim| self.should_tick_level(lp, dim)),
        );
        if dims.is_empty() {
            dims.push(Dim::Overworld);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn levels_to_tick(&self, lp: &crate::game::server_side::ServerTurn) -> Vec<Dim> {
        let mut dims = Vec::new();
        self.select_tick_levels(lp, &mut dims);
        dims
    }

    fn should_tick_level(&self, lp: &crate::game::server_side::ServerTurn, dim: Dim) -> bool {
        // `/forceload`ed chunks, or a native mod's tickets.
        let streaming = if dim == lp.common.lv.dim() {
            Some(&lp.lv.streaming)
        } else {
            self.server.levels.0.home(dim).map(|p| &p.server.streaming)
        };
        streaming.is_some_and(|s| !s.forced.is_empty())
            || self.server.lan.as_ref().is_some_and(|h| {
                h.hub.guests.iter().any(|g| {
                    g.dimension == dim.id() && g.participates_in_player_simulation()
                })
            })
            // A viewer count not yet told to 0 (`tick_mod_container_viewers`).
            || self.server.mod_container_viewers.keys().any(|(k, _)| *k == dim.id())
            || self.player_bed_levels().any(|b| b == dim)
            || self.server.game_tests.0.has_tests_in(dim)
            || self.pregen_level() == Some(dim)
            // An arrival or its portal ticket keeps the destination level active.
            || self.has_portal_arrivals(dim)
            || self.server.server_trips.iter().any(|trip| trip.spawn_destination_areas(dim).next().is_some())
            || !self.portal_tickets_in(lp, dim).is_empty()
            // A viewed `Ticking` area (#3716), for its chunks only.
            || self.viewed_level(dim) == Some(true)
    }

    /// A loading-only ticket needs chunk work, not an active simulation.
    pub(in crate::game::server_side) fn has_spawn_tickets(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> bool {
        if self.server.lan.as_ref().is_some_and(|host| {
            host.hub
                .lan
                .configuration_tasks
                .loading_spawns(dim.id())
                .next()
                .is_some()
        }) {
            return true;
        }
        if dim == lp.common.lv.dim() {
            lp.lv.chunk_ticking.tickets.spawn_areas().next().is_some()
        } else {
            self.server.levels.0.home(dim).is_some_and(|p| {
                p.server
                    .chunk_ticking
                    .tickets
                    .spawn_areas()
                    .next()
                    .is_some()
            })
        }
    }

    /// The portal tickets of `dim`'s level (`placePortalTicket`, or saved).
    pub(in crate::game) fn portal_tickets_in<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> &'a [PortalTicket] {
        if dim == lp.common.lv.dim() {
            lp.lv.chunk_ticking.tickets.portal_tickets()
        } else {
            self.server
                .levels
                .0
                .home(dim)
                .map_or(&[], |p| p.server.chunk_ticking.tickets.portal_tickets())
        }
    }

    /// The areas the level in place's portal tickets keep streamed: around each
    /// exit its block-ticking chunks and their neighbours, the ring vanilla
    /// keeps `FULL` (level 33), so the outer block-ticking ring is a ticking
    /// chunk too; and at least the chunks its expiry waits for
    /// (`portal_ticket_can_expire`).
    pub(in crate::game::server_side) fn portal_ticket_areas(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<((i32, i32), i32)> {
        let block_ticking = i32::from(sunrise_sim::ticket_levels::BLOCK_TICKING);
        lp.lv
            .chunk_ticking
            .tickets
            .portal_tickets()
            .iter()
            .map(|t| (t.chunk, (block_ticking - t.level).max(1)))
            .collect()
    }

    /// Advance light jobs queued on levels that neither ticked nor ran a view pass
    /// this server tick, without switching `self.dim` or running chunk generation/unloads.
    pub fn update_parked_light(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ticked: &[Dim],
    ) {
        let viewed_active = self
            .server
            .lan
            .as_ref()
            .is_some_and(|h| h.hub.viewed.active());
        let turn_dim = lp.common.lv.dim();
        let turn_pending = !ticked.contains(&turn_dim)
            && !(viewed_active && self.needs_view_pass(turn_dim))
            && !lp.lv.streaming.paused
            && lp.lv.streaming.has_pending_light(&lp.common.lv.world);
        let pending: Vec<Dim> = self
            .server
            .levels
            .0
            .iter_home()
            .filter_map(|(dim, home)| {
                (!ticked.contains(&dim)
                    && !(viewed_active && self.needs_view_pass(dim))
                    && !home.server.streaming.paused
                    && home.server.streaming.has_pending_light(&home.common.world))
                .then_some(dim)
            })
            .collect();
        if turn_pending {
            self.ask_edited_light_emission(lp, turn_dim);
            if lp.common.lv.dim() == turn_dim {
                lp.lv.streaming.update_light(&mut lp.common.lv.world);
            }
        }
        for dim in pending {
            self.ask_edited_light_emission(lp, dim);
            if let Some(home) = self.server.levels.0.home_mut(dim) {
                home.server.streaming.update_light(&mut home.common.world);
            }
        }
    }

    /// Whether saving is currently disabled (`/save-off`, `ServerLevel.noSave`).
    fn saving_disabled(&self) -> bool {
        self.server
            .server_lists
            .0
            .as_ref()
            .is_some_and(|lists| !lists.lock().unwrap().autosave)
    }

    pub fn evict_idle_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        // Runtime level opens/closes are applied outside this pass. Read each parked level
        // in creation order, after previous unload listeners have had a chance to activate it.
        for index in 0..self.server.levels.0.order.len() {
            if self.saving_disabled() {
                break;
            }
            let dim = self.server.levels.0.order[index];
            if dim == Dim::Overworld
                || !self.server.levels.0.home(dim).is_some_and(|p| {
                    (!p.common.world.chunks.is_empty() || !p.common.store.is_empty())
                        && !p.server.streaming.has_unknown_tickets()
                })
                || self.should_tick_level(lp, dim)
                || self.needs_view_pass(dim)
                || self.has_spawn_tickets(lp, dim)
                || self.has_async_chunk_requests(dim)
                || self.vehicle_waits_in(dim)
            {
                continue;
            }
            continue_past_refusals(
                self.evict_idle_level_chunks(lp, dim),
                format_args!("idle level {}", dim.id()),
            )?;
        }
        Ok(())
    }

    pub fn evict_idle_level_chunks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<()> {
        if self.saving_disabled() {
            return Ok(());
        }
        let Some(id) = LevelId::loaded(lp, self, dim) else {
            return Ok(());
        };
        match self.run_in_level(lp, id, |g, lp| {
            let prev_radius = lp.lv.streaming.radius;
            let prev_paused = lp.lv.streaming.paused;
            let prev_extra = std::mem::take(&mut lp.lv.streaming.extra);
            lp.lv.streaming.radius = -1;
            lp.lv.streaming.paused = false;
            lp.lv.streaming.force_unload_sweep();
            let evicted = g.server_update_world_with_eviction(lp, true);
            g.rebuild_chunk_tickets(lp, false);
            lp.lv.streaming.radius = prev_radius;
            lp.lv.streaming.paused = prev_paused;
            lp.lv.streaming.extra = prev_extra;
            evicted
        }) {
            Ok(evicted) => evicted,
            Err(_) => Ok(()),
        }
    }

    /// Save and retire an explicitly unloaded runtime level, publishing its chunk and level unloads.
    pub fn close_parked_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> std::result::Result<(), CloseFailure> {
        self.close_parked_level_then(lp, dim, |_| {})
    }

    /// As `close_parked_level`; `then` runs once the close is committed and its save retired, even if a destructor panicked.
    pub(in crate::game) fn close_parked_level_then(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        then: impl FnOnce(&mut Self),
    ) -> std::result::Result<(), CloseFailure> {
        debug_assert!(
            !dim.is_builtin(),
            "built-in levels stay open until server shutdown"
        );
        if self.server.players.in_player_action() {
            return Err(CloseFailure::Busy);
        }
        if self.server.levels.0.slot(dim).is_none() {
            return Err("the level is not open".into());
        }
        let Some(id) = LevelId::loaded(lp, self, dim) else {
            return Err(CloseFailure::Busy);
        };
        self.close_level_then(lp, id, then)
    }

    /// `LevelLifecycle::close`: six one-way steps, each recording its progress bit; a parked close ends `Vacant`.
    pub(in crate::game) fn close_level_then(
        &mut self,
        lp: &mut ServerTurn,
        id: LevelId,
        then: impl FnOnce(&mut Self),
    ) -> std::result::Result<(), CloseFailure> {
        if self.server.players.in_player_action()
            || crate::game::server_side::native_departures::departures_draining()
        {
            return Err(CloseFailure::Busy);
        }
        let levels = &self.server.levels.0;
        let Some(slot) = levels
            .closable_home_slot(id.key.dim)
            .filter(|&slot| slot == id.slot)
        else {
            return Err(CloseFailure::Busy);
        };
        let Some(life) = levels.life(id.key).cloned() else {
            return Err("the level is not open".into());
        };
        if life.phase() != LifePhase::Live || life.is_faulted() || levels.root == Some(slot) {
            return Err(CloseFailure::Busy);
        }
        if !self.common.transactions.releases(id.key.instance) {
            return Err(CloseFailure::Busy);
        }
        life.set_phase(LifePhase::Closing(CloseStep::HooksRunning));
        self.close_hook_steps(lp, slot, &life, CloseMode::Unload)?;
        self.close_bookkeeping(lp, &life);
        self.retire_closed_slot(slot, &life, then)
    }

    /// Close steps 3 and 4: what runs callbacks, inside the level under its closing ticket; a failure faults the slot.
    fn close_hook_steps(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        life: &Rc<LevelLife>,
        mode: CloseMode,
    ) -> std::result::Result<(), CloseFailure> {
        let key = life.key;
        let depth = self.common.transactions.len();
        let previous = self
            .server
            .levels
            .0
            .grant_ticket(key.instance, EntryTicket::Closing);
        let step = std::cell::Cell::new(CloseStep::HooksRunning);
        let ran = {
            let ticket = TicketGuard {
                game: self,
                previous,
            };
            let game = &mut *ticket.game;
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let installed = game.server.levels.0.turn == Some(slot);
                let body = |g: &mut Self, lp: &mut ServerTurn| -> Result<()> {
                    g.close_inside(lp, life, mode, depth, &step)
                };
                if installed {
                    body(game, lp).map_err(|e| e.to_string())
                } else {
                    match game.run_in_slot(lp, slot, body) {
                        Ok(done) => done.map_err(|e| e.to_string()),
                        Err(why) => Err(why.to_string()),
                    }
                }
            }))
        };
        let error = match ran {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error,
            Err(payload) => {
                let error = panic_text(payload.as_ref());
                self.server.levels.0.mark_faulted(
                    key,
                    SlotFault::CloseAfterHooks {
                        step: step.get(),
                        error: error.clone(),
                    },
                );
                if mode == CloseMode::Unload {
                    std::panic::resume_unwind(payload);
                }
                return Err(CloseFailure::Open(error.into()));
            }
        };
        self.server.levels.0.mark_faulted(
            key,
            SlotFault::CloseAfterHooks {
                step: step.get(),
                error: error.clone(),
            },
        );
        Err(CloseFailure::Open(error.into()))
    }

    /// Step 3's departure bit, set only when the drain ran and accounted for every row it owed.
    fn record_drain(life: &LevelLife, report: DrainReport) -> Result<()> {
        match report {
            DrainReport::Drained(_) | DrainReport::Empty => {
                life.add_progress(CloseProgress::DEPARTURES_DRAINED);
                Ok(())
            }
            DrainReport::Deferred | DrainReport::Reentrant => {
                Err(format!("the owed departures were not drained: {report:?}").into())
            }
        }
    }

    /// Steps 3 and 4 with the closing level installed.
    fn close_inside(
        &mut self,
        lp: &mut ServerTurn,
        life: &LevelLife,
        mode: CloseMode,
        depth: usize,
        step: &std::cell::Cell<CloseStep>,
    ) -> Result<()> {
        let dim = life.key.dim;
        match mode {
            CloseMode::Unload => {
                // Vanilla saves the level's chunks before their unload hooks.
                self.native_chunks_loaded(lp);
                life.add_progress(CloseProgress::CHUNKS_TOLD);
                self.settle_frames(lp, depth)
                    .map_err(|why| format!("frames did not settle: {why:?}"))?;
                let drained = self.drain_departures(lp);
                Self::record_drain(life, drained)?;
                for key in lp
                    .lv
                    .streaming
                    .columns_with_outstanding_light(&lp.common.lv.world)
                {
                    if let Some(chunk) = lp.common.lv.world.chunks.get_mut(&key) {
                        Arc::make_mut(chunk).lit = false;
                        lp.common.lv.world.dirty_light.insert(key);
                    }
                }
                self.save_level(lp, true)?;
                life.add_progress(CloseProgress::SAVED);
                step.set(CloseStep::Saved);
                life.set_phase(LifePhase::Closing(CloseStep::Saved));
                let chunks: Vec<_> = lp.common.lv.world.chunks.values().cloned().collect();
                self.native_chunks_unloaded(lp, &chunks);
            }
            CloseMode::Stop => {
                let drained = self.drain_departures_contained(lp, life.key);
                Self::record_drain(life, drained)?;
                lp.lv.save.0.flush()?;
                life.add_progress(CloseProgress::SAVED);
                step.set(CloseStep::Saved);
                life.set_phase(LifePhase::Closing(CloseStep::Saved));
                lp.lv.streaming.abort_generation();
            }
        }
        if life.progress().contains(CloseProgress::LOAD_PUBLISHED)
            && !life.progress().contains(CloseProgress::UNLOAD_PUBLISHED)
            && self.server.levels.0.order.contains(&dim)
        {
            life.add_progress(CloseProgress::UNLOAD_PUBLISHED);
            step.set(CloseStep::UnloadPublished);
            life.set_phase(LifePhase::Closing(CloseStep::UnloadPublished));
            self.native_level_unload(lp, dim.id());
        }
        self.remove_level_fake_players(dim.id());
        life.add_progress(CloseProgress::FAKE_PLAYERS_REMOVED);
        let world = &mut lp.common.lv.world;
        world.capability_generations.invalidate_all_listeners();
        world.block_entities.invalidate_capability_listeners();
        world.water_tickets.clear();
        life.add_progress(CloseProgress::CAPABILITIES_INVALIDATED);
        self.settle_frames(lp, depth)
            .map_err(|why| format!("frames did not settle: {why:?}"))?;
        // Its entities' attachments are saved with them; they leave memory too.
        for id in level_entity_ids(&lp.common.lv) {
            self.common.entity_attachments.remove(&id);
            self.common.entity_attachments.remove_collider(id);
        }
        life.add_progress(CloseProgress::ATTACHMENTS_RETIRED);
        Ok(())
    }

    /// Close step 5, callback-free: the level leaves every table that names it.
    fn close_bookkeeping(&mut self, lp: &mut ServerTurn, life: &LevelLife) {
        let dim = life.key.dim;
        life.set_phase(LifePhase::Closing(CloseStep::Settled));
        let levels = &mut self.server.levels.0;
        if let Some(index) = levels.order.iter().position(|&level| level == dim) {
            levels.retire_at(index);
        }
        levels.close_incarnation(dim);
        self.common.creatures.custom_spawners.remove(&dim);
        self.common.attachment_indexes.remove(&dim);
        self.common.passages.retire_level(dim.key());
        let row = if lp.common.lv.instance_id() == life.key.instance {
            lp.lv.hub_level
        } else {
            self.server.levels.0.parked_hub_row(life.key)
        };
        if let (Some(row), Some(host)) = (row, self.server.lan.as_mut()) {
            host.hub.retire_row(row);
        }
        self.clear_async_chunk_requests_for_dim(lp, dim);
        self.close_saved_chunk_readers_for_dim(dim);
        self.close_detached_generators_for_dim(dim);
        life.add_progress(CloseProgress::BOOKKEEPING_DONE);
    }

    /// Close step 6: the registry retires the lifetime, the slot goes `Vacant`, the record drops under `catch_unwind`, and the save retires whatever the drop did.
    fn retire_closed_slot(
        &mut self,
        slot: LevelSlotId,
        life: &LevelLife,
        then: impl FnOnce(&mut Self),
    ) -> std::result::Result<(), CloseFailure> {
        let Ok(removed) = self.server.levels.0.close(slot) else {
            self.server.levels.0.mark_faulted(
                life.key,
                SlotFault::CloseAfterHooks {
                    step: CloseStep::Settled,
                    error: "the closed slot was pinned or moved".into(),
                },
            );
            return Err(CloseFailure::Busy);
        };
        let save = removed.server.save.0.clone();
        // The streamer's drop drains in-flight saves first; a panicking destructor must not skip the retire.
        let unwound =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(removed))).err();
        let retired = self.server.session.retire_save(&save);
        if retired.is_ok() {
            life.add_progress(CloseProgress::SAVE_RETIRED);
        }
        then(self);
        if let Some(payload) = unwound {
            std::panic::resume_unwind(payload);
        }
        retired.map_err(|why| CloseFailure::Closed(why.to_string().into()))
    }

    /// Stop's close of a healthy parked level: the normal steps, then whatever a failed step left, by its unset bits.
    fn stop_parked(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        life: &Rc<LevelLife>,
        ticket: &StopTicket,
    ) -> std::result::Result<(), CloseFailure> {
        life.set_phase(LifePhase::Closing(CloseStep::HooksRunning));
        match self.close_hook_steps(lp, slot, life, CloseMode::Stop) {
            Ok(()) => {
                self.close_bookkeeping(lp, life);
                self.retire_closed_slot(slot, life, |_| {})
            }
            Err(error) => {
                if let Err(more) = self.stop_faulted(lp, slot, life, ticket) {
                    log::error!("Exception closing the level {}: {more}", life.key.dim.id());
                }
                Err(error)
            }
        }
    }

    /// Stop finishes a faulted parked slot: entered under the stop ticket, only the steps whose bit is unset, once each, never a save; its save still retires.
    fn stop_faulted(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        life: &Rc<LevelLife>,
        ticket: &StopTicket,
    ) -> std::result::Result<(), CloseFailure> {
        let key = life.key;
        let refused = self
            .run_in_stop_slot(lp, slot, ticket, |g, lp| {
                g.finish_faulted_inside(lp, life);
            })
            .err();
        self.finish_faulted_parked(key, life, ticket);
        if let Some(why) = refused {
            let text = format!(
                "{} could not be entered to finish its close ({why}); it stays open",
                key.dim.id()
            );
            return Err(CloseFailure::Open(text.into()));
        }
        if !life.progress().contains(CloseProgress::DEPARTURES_DRAINED) {
            let text = format!(
                "{} still owes leave notices after its drain; it stays open",
                key.dim.id()
            );
            return Err(CloseFailure::Open(text.into()));
        }
        if !life.progress().contains(CloseProgress::BOOKKEEPING_DONE) {
            self.close_bookkeeping(lp, life);
        }
        self.retire_closed_slot(slot, life, |_| {})
    }

    /// The unset close steps of a faulted lifetime that is installed: departures resumed under containment, one owed unload hook, then the callback-free ones.
    fn finish_faulted_inside(&mut self, lp: &mut ServerTurn, life: &LevelLife) {
        let key = life.key;
        if !life.progress().contains(CloseProgress::DEPARTURES_DRAINED) {
            let drained = self.drain_departures_contained(lp, key);
            if let Err(why) = Self::record_drain(life, drained) {
                log::error!("{}: {why}", key.dim.id());
            }
        }
        let done = life.progress();
        if done.contains(CloseProgress::LOAD_PUBLISHED)
            && !done.contains(CloseProgress::UNLOAD_PUBLISHED)
            && self.server.levels.0.order.contains(&key.dim)
        {
            life.add_progress(CloseProgress::UNLOAD_PUBLISHED);
            let told = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.native_level_unload(lp, key.dim.id());
            }));
            if let Err(payload) = told {
                log::error!(
                    "the unload hook of {} panicked during stop: {}",
                    key.dim.id(),
                    panic_text(payload.as_ref())
                );
            }
        }
        if !done.contains(CloseProgress::FAKE_PLAYERS_REMOVED) {
            self.remove_level_fake_players(key.dim.id());
            life.add_progress(CloseProgress::FAKE_PLAYERS_REMOVED);
        }
        if !done.contains(CloseProgress::CAPABILITIES_INVALIDATED) {
            let world = &mut lp.common.lv.world;
            world.capability_generations.invalidate_all_listeners();
            world.block_entities.invalidate_capability_listeners();
            world.water_tickets.clear();
            life.add_progress(CloseProgress::CAPABILITIES_INVALIDATED);
        }
        if !done.contains(CloseProgress::ATTACHMENTS_RETIRED) {
            for id in level_entity_ids(&lp.common.lv) {
                self.common.entity_attachments.remove(&id);
                self.common.entity_attachments.remove_collider(id);
            }
            life.add_progress(CloseProgress::ATTACHMENTS_RETIRED);
        }
    }

    /// The callback-free steps a faulted parked slot still owes when it could not be entered.
    fn finish_faulted_parked(&mut self, key: LevelKey, life: &LevelLife, ticket: &StopTicket) {
        let done = life.progress();
        if !done.contains(CloseProgress::FAKE_PLAYERS_REMOVED) {
            self.remove_level_fake_players(key.dim.id());
            life.add_progress(CloseProgress::FAKE_PLAYERS_REMOVED);
        }
        let mut ids = Vec::new();
        if let Some(parts) = self.server.levels.0.faulted_parts_mut(key, ticket) {
            if !done.contains(CloseProgress::CAPABILITIES_INVALIDATED) {
                let world = &mut parts.common.world;
                world.capability_generations.invalidate_all_listeners();
                world.block_entities.invalidate_capability_listeners();
                world.water_tickets.clear();
                life.add_progress(CloseProgress::CAPABILITIES_INVALIDATED);
            }
            if !done.contains(CloseProgress::ATTACHMENTS_RETIRED) {
                ids.extend(level_entity_ids(parts.common));
            }
        }
        if !done.contains(CloseProgress::ATTACHMENTS_RETIRED) {
            for id in &ids {
                self.common.entity_attachments.remove(id);
                self.common.entity_attachments.remove_collider(*id);
            }
            life.add_progress(CloseProgress::ATTACHMENTS_RETIRED);
        }
    }

    /// Stop's entry into a faulted (or healthy) parked slot; the scope restores the turn's own level on every exit.
    fn run_in_stop_slot<R>(
        &mut self,
        lp: &mut ServerTurn,
        slot: LevelSlotId,
        ticket: &StopTicket,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> std::result::Result<R, NotEntered> {
        let token = self.server.levels.0.begin_stop(slot, ticket)?;
        self.server.levels.0.swap_in(&token, lp);
        let guard = LevelGuard {
            game: self,
            lp,
            token: Some(token),
        };
        let value = f(&mut *guard.game, &mut *guard.lp);
        drop(guard);
        Ok(value)
    }

    /// The mods hear `dim`'s level open (`LevelEvent.Load`), on a server.
    pub fn native_level_opened(&mut self, lp: &mut crate::game::server_side::ServerTurn, dim: Dim) {
        if self.common.is_logical_server() {
            self.open_level_fight(lp, dim);
        }
        if !self.common.is_logical_server() || self.server.levels.0.order.contains(&dim) {
            return;
        }
        let in_place = dim == lp.common.lv.dim();
        if !in_place && self.server.levels.0.home_mut(dim).is_none() {
            log::error!("{} opened with no level to open", dim.id());
            return;
        }
        if let Some(level) = self.level(lp, dim.id()) {
            let target = if in_place {
                Some(&mut *lp.common.lv)
            } else {
                self.server.levels.0.home_mut(dim).map(|p| &mut *p.common)
            };
            if let Some(target) = target {
                crate::game::attachment_index::bind_level_attachments(
                    &mut self.common.attachment_indexes,
                    target,
                    level,
                );
            }
        }
        let key = if in_place {
            Some(LevelKey::of(&lp.common.lv))
        } else {
            self.server
                .levels
                .0
                .home(dim)
                .map(|home| LevelKey::of(&home.common))
        };
        let levels = &mut self.server.levels.0;
        levels.announce(dim);
        levels.open_incarnation(dim);
        self.init_custom_spawners(lp, dim);
        self.native_level_load(lp, dim.id());
        // An opening lifetime publishes its load only when `publish_open` commits it.
        if let Some(life) = key.and_then(|key| self.server.levels.0.life(key))
            && life.phase() == LifePhase::Live
        {
            life.add_progress(CloseProgress::LOAD_PUBLISHED);
        }
    }

    /// Closes every open level with the server: parked ones in order, faulted ones by their unset steps, the root last as the shell.
    pub fn close_loaded_levels_for_stop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> StopOutcome {
        self.stop_levels(lp)
    }

    /// Stop's one close executor: each level apart, so a panic in one never skips the next; it returns the first panic and every level that had to stay registered.
    pub(in crate::game) fn stop_levels(&mut self, lp: &mut ServerTurn) -> StopOutcome {
        assert!(
            !self.server.players.in_player_action(),
            "the server stops between player actions"
        );
        assert_eq!(
            self.server.levels.0.depth, 0,
            "the server stops outside level scopes"
        );
        let ticket = StopTicket(());
        let root_dim = lp.common.lv.dim();
        let dims = self.loaded_level_order(lp);
        let faulted: Vec<Dim> = self
            .server
            .levels
            .0
            .slots
            .iter()
            .filter(|slot| {
                matches!(
                    slot.state,
                    SlotState::Faulted {
                        record: Some(_),
                        ..
                    }
                )
            })
            .map(|slot| slot.dim)
            .collect();
        let mut outcome = StopOutcome::default();
        for dim in dims
            .iter()
            .copied()
            .chain(faulted)
            .filter(|&dim| dim != root_dim)
        {
            let panicked = self.stop_contained(dim, |g| g.stop_one_level(lp, dim, &ticket));
            if let Some(text) = panicked {
                outcome.panic.get_or_insert(text);
            }
            let transactions = &self.common.transactions;
            if let Some(kept) = self
                .server
                .levels
                .0
                .stop_leftover(dim, &|instance| !transactions.releases(instance))
                && !outcome.retained.iter().any(|seen| seen.dim == kept.dim)
            {
                outcome.retained.push(kept);
            }
        }
        if let Some(text) = self.stop_contained(root_dim, |g| g.close_root_for_stop(lp, &ticket)) {
            outcome.panic.get_or_insert(text);
        }
        let transactions = &self.common.transactions;
        outcome.retained.extend(
            self.server
                .levels
                .0
                .stop_leftover(root_dim, &|instance| !transactions.releases(instance)),
        );
        for kept in &outcome.retained {
            log::error!("stop kept a level open: {kept}");
        }
        outcome
    }

    /// Runs one level's stop under its own `catch_unwind`; after a panic the level gets one more pass over its unset steps.
    fn stop_contained(
        &mut self,
        dim: Dim,
        mut close: impl FnMut(&mut Self) -> std::result::Result<(), CloseFailure>,
    ) -> Option<String> {
        let report =
            |result: std::thread::Result<std::result::Result<(), CloseFailure>>| match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => {
                    log::error!("Exception closing the level {}: {error}", dim.id());
                    None
                }
                Err(payload) => {
                    let text = panic_text(payload.as_ref());
                    log::error!("Exception closing the level {}: {text}", dim.id());
                    Some(text)
                }
            };
        let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| close(self)));
        let panicked = report(first)?;
        let again = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| close(self)));
        report(again);
        Some(panicked)
    }

    /// One parked level at stop: healthy ones close, faulted ones and closes an unwind cut finish their unset steps.
    fn stop_one_level(
        &mut self,
        lp: &mut ServerTurn,
        dim: Dim,
        ticket: &StopTicket,
    ) -> std::result::Result<(), CloseFailure> {
        let levels = &self.server.levels.0;
        let Some(slot) = levels.slot(dim) else {
            return Ok(());
        };
        let Some(entry) = levels.live(slot) else {
            return Ok(());
        };
        let (life, parked_fault) = match &entry.state {
            SlotState::Home { life, .. } => (Rc::clone(life), false),
            SlotState::Faulted {
                life,
                record: Some(_),
                ..
            } => (Rc::clone(life), true),
            _ => return Ok(()),
        };
        if entry.pins > 0
            || life.pins() > 0
            || !self.common.transactions.releases(life.key.instance)
        {
            return Err(CloseFailure::Busy);
        }
        if parked_fault {
            return self.stop_faulted(lp, slot, &life, ticket);
        }
        if life.phase() != LifePhase::Live {
            self.server.levels.0.mark_faulted(
                life.key,
                SlotFault::RestCheck("a close was cut by an unwind".into()),
            );
            return self.stop_faulted(lp, slot, &life, ticket);
        }
        self.stop_parked(lp, slot, &life, ticket)
    }

    /// The root goes last: its steps run installed, a faulted root by its unset bits, then its slot becomes the shell.
    fn close_root_for_stop(
        &mut self,
        lp: &mut ServerTurn,
        _ticket: &StopTicket,
    ) -> std::result::Result<(), CloseFailure> {
        let levels = &self.server.levels.0;
        let Some(turn) = levels.turn else {
            return Ok(());
        };
        let Some(SlotState::InTurn { life, .. }) = levels.live(turn).map(|slot| &slot.state) else {
            return Ok(());
        };
        let life = Rc::clone(life);
        if life.pins() > 0 || !self.common.transactions.releases(life.key.instance) {
            return Err(CloseFailure::Busy);
        }
        let mut failure = None;
        if !life.is_faulted() && life.phase() == LifePhase::Live {
            life.set_phase(LifePhase::Closing(CloseStep::HooksRunning));
            failure = self
                .close_hook_steps(lp, turn, &life, CloseMode::Stop)
                .err();
        }
        if life.is_faulted() {
            self.finish_faulted_inside(lp, &life);
        }
        if (failure.is_some() || life.is_faulted())
            && !life.progress().contains(CloseProgress::DEPARTURES_DRAINED)
        {
            let text = format!(
                "{} still owes leave notices after its drain; it stays open",
                life.key.dim.id()
            );
            return Err(failure.unwrap_or_else(|| CloseFailure::Open(text.into())));
        }
        if !life.progress().contains(CloseProgress::BOOKKEEPING_DONE) {
            self.close_bookkeeping(lp, &life);
        }
        self.server
            .levels
            .0
            .shell_installed_root()
            .map_err(|Busy| CloseFailure::Busy)?;
        failure.map_or(Ok(()), Err)
    }

    /// The mods hear `dim`'s level close (`LevelEvent.Unload`), once for
    /// each open they heard.
    pub fn native_level_closed(&mut self, lp: &mut crate::game::server_side::ServerTurn, dim: Dim) {
        if self.server.players.in_player_action() {
            debug_assert!(false, "a level closes between player actions");
            return;
        }
        self.remove_level_fake_players(dim.id());
        if let Some(index) = self
            .server
            .levels
            .0
            .order
            .iter()
            .position(|&level| level == dim)
        {
            self.native_level_unload(lp, dim.id());
            self.server.levels.0.retire_at(index);
        }
        self.server.levels.0.close_incarnation(dim);
        if dim == lp.common.lv.dim() {
            let world = &mut lp.common.lv.world;
            world.capability_generations.invalidate_all_listeners();
            world.block_entities.invalidate_capability_listeners();
            world.water_tickets.clear();
        } else if let Some(world) = self
            .server
            .levels
            .0
            .home_mut_of(dim.id())
            .map(|level| &mut level.common.world)
        {
            world.capability_generations.invalidate_all_listeners();
            world.block_entities.invalidate_capability_listeners();
            world.water_tickets.clear();
        }
        self.common.creatures.custom_spawners.remove(&dim);
        self.common.attachment_indexes.remove(&dim);
        self.common.passages.retire_level(dim.key());
        self.clear_async_chunk_requests_for_dim(lp, dim);
        self.close_saved_chunk_readers_for_dim(dim);
        self.close_detached_generators_for_dim(dim);
    }

    /// Run the requested level save passes. `level_save` fires after a pass even if an
    /// individual record failed and was reported. A failed awaited flush ends the pass with
    /// an error and no hook. Enter each open level in a scope so the active level is restored.
    pub fn run_requested_saves(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if sunrise_gameplay_common::game::CommonGame::admit_entity_save().is_err() {
            return;
        }
        let requested = std::mem::take(&mut self.server.levels.0.requested_saves);
        if requested.is_empty() || !self.common.is_logical_server() {
            return;
        }
        for dim in requested {
            let Some(id) = LevelId::loaded(lp, self, dim) else {
                log::error!(
                    "saving {} on a mod's request failed: {}",
                    dim.id(),
                    NotEntered::Stale
                );
                continue;
            };
            match self.run_in_level(lp, id, |g, lp| g.save_level(lp, true)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log::error!("saving {} on a mod's request failed: {e}", dim.id()),
                Err(e) => log::error!("saving {} on a mod's request failed: {e}", dim.id()),
            }
        }
    }

    pub fn save_all_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        let dims = self.loaded_level_order(lp);
        let mut failed: Option<Box<dyn std::error::Error>> = None;
        for dim in dims {
            let id = LevelId::loaded(lp, self, dim).ok_or(NotEntered::Stale)?;
            // A failed chunk never stops vanilla's `saveAllChunks` from saving the later levels.
            if let Err(error) = self.run_in_level(lp, id, |g, lp| g.save_level(lp, wait))? {
                // A failure that makes the save unsafe outranks an earlier level's refused entity chunks.
                let refusal = is_publication_refusal;
                match failed.take() {
                    Some(first) if refusal(first.as_ref()) && !refusal(error.as_ref()) => {
                        log::error!("Sunrise: an earlier level also failed to save: {first}");
                        failed = Some(error);
                    }
                    Some(first) => {
                        log::error!("Sunrise: level {} also failed to save: {error}", dim.id());
                        failed = Some(first);
                    }
                    None => failed = Some(error),
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

#[cfg(any(test, feature = "test-support"))]
fn dim_fallback_key(dim: Dim) -> (u8, &'static str) {
    match dim {
        Dim::Overworld => (0, ""),
        Dim::Nether => (1, ""),
        Dim::End => (2, ""),
        Dim::Extra(_) => (3, dim.id()),
    }
}

fn slowest_steps(notes: &[(f32, String)]) -> String {
    let list: Vec<String> = notes
        .iter()
        .map(|(ms, what)| {
            format!(
                "{what} {}",
                sunrise_core::java_number::format_fixed(f64::from(*ms), 1)
            )
        })
        .collect();
    list.join(", ")
}

/// A parked or installed chunk pump: it holds a pin and the exact key, and ends an unsettled column wait on every exit.
struct PumpScope<'s, 'g> {
    game: &'s mut crate::game::ServerGame<'g>,
    lp: &'s mut ServerTurn,
    key: LevelKey,
    chunk: (i32, i32),
    unsettled: bool,
    pin: LevelPin,
}

impl PumpScope<'_, '_> {
    fn parts(
        &mut self,
    ) -> std::result::Result<(&mut ChunkStreamer, &mut World), level_parts::PartsMiss> {
        self.game.full_load_level_exact(self.lp, &self.pin)
    }
}

impl Drop for PumpScope<'_, '_> {
    fn drop(&mut self) {
        if !std::mem::take(&mut self.unsettled) {
            return;
        }
        let (key, chunk) = (self.key, self.chunk);
        match self.game.full_load_level_exact(self.lp, &self.pin) {
            Ok((streaming, world)) => {
                streaming.end_full_column(world, chunk);
            }
            Err(miss) => {
                // Pinned, so any miss is a broken registry: poison and mark, never skip silently.
                let levels = &mut self.game.server.levels.0;
                levels.mark_faulted(key, SlotFault::RestCheck(format!("pump owner {miss:?}")));
                levels.poison("pump owner unreachable");
            }
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// `Level.getChunk(x, z)` (`ServerChunkCache.getChunk(x, z, FULL, true)`) on the server
    /// thread: column `chunk` of the level in place (`parked: None`) or of the parked level
    /// `parked`, without switching levels, loaded or generated to FULL (resident and lit) under
    /// an `UNKNOWN` ticket (`ChunkStreamer::begin_full_column`). It blocks until then, with no
    /// timeout, as vanilla's `managedBlock`. Each column the wait brings in is announced while
    /// it is resident, before this returns: its `dynamic_light` cells asked (the light job
    /// waits for them) and `chunk_load` fired, at the same point as vanilla's FULL task fires
    /// NeoForge's `ChunkEvent.Load` inside `getChunk`. `Ok` once FULL; `Failed` when a
    /// generation the column needs panicked, before or during the wait
    /// (`ChunkStreamer::full_column_failed`); `Unloaded` when `begin_full_column` refuses, when
    /// the level is gone, and when generation is aborted during the wait.
    pub(in crate::game::server_side) fn load_full_chunk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parked: Option<mod_api::LevelRef>,
        chunk: (i32, i32),
    ) -> std::result::Result<(), mod_api::ChunkLoadError> {
        use mod_api::ChunkLoadError;
        use sunrise_level::chunk_streamer::{FullColumn, full_column_ready};
        let (id, raw) = match parked {
            Some(level) => {
                let live = self
                    .live_level(lp, level)
                    .map_err(|_| ChunkLoadError::Unloaded)?;
                (live.id(), Some(live.raw()))
            }
            None => (
                LevelId::loaded(lp, self, lp.common.lv.dim()).ok_or(ChunkLoadError::Unloaded)?,
                None,
            ),
        };
        let pin = self
            .server
            .levels
            .0
            .pin(lp, id)
            .map_err(|_| ChunkLoadError::Unloaded)?;
        let key = pin.key();
        let mut scope = PumpScope {
            game: self,
            lp,
            key,
            chunk,
            unsettled: false,
            pin,
        };
        let (streaming, world) = scope.parts().map_err(|_| ChunkLoadError::Unloaded)?;
        match streaming.begin_full_column(world, chunk) {
            FullColumn::Ready => return Ok(()),
            FullColumn::Refused => return Err(ChunkLoadError::Unloaded),
            FullColumn::Failed => return Err(ChunkLoadError::Failed),
            FullColumn::Pending => {}
        }
        scope.unsettled = true;
        loop {
            let (streaming, world) = scope.parts().map_err(|_| ChunkLoadError::Unloaded)?;
            let alive = streaming.pump_column(world);
            scope.game.announce_synchronous_loads(scope.lp, key, raw);
            let (streaming, world) = scope.parts().map_err(|_| ChunkLoadError::Unloaded)?;
            let failed = streaming.full_column_failed(chunk);
            if !alive || failed || full_column_ready(world, chunk) {
                let ended = streaming.end_full_column(world, chunk);
                scope.unsettled = false;
                return if ended {
                    Ok(())
                } else if failed {
                    Err(ChunkLoadError::Failed)
                } else {
                    Err(ChunkLoadError::Unloaded)
                };
            }
            streaming.wait(Duration::from_millis(5));
        }
    }

    /// The streaming and world of the pinned lifetime, installed or parked, through the exact resolver.
    fn full_load_level_exact<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        pin: &LevelPin,
    ) -> std::result::Result<(&'a mut ChunkStreamer, &'a mut World), level_parts::PartsMiss> {
        let parts = self
            .server
            .levels
            .0
            .physical_parts_mut(lp, level_parts::LevelAt::Pinned(pin))?;
        Ok((&mut parts.server.streaming, &mut parts.common.world))
    }

    /// The columns a synchronous load brought into the level, announced with dynamic light asked first.
    fn announce_synchronous_loads(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: LevelKey,
        parked: Option<mod_api::LevelRef>,
    ) {
        let Some(level) = parked else {
            self.ask_loaded_light_emission(lp, 0);
            self.native_chunks_loaded(lp);
            return;
        };
        let id = key.dim.id();
        let levels = &mut self.server.levels.0;
        let Some(world) = levels
            .slot_of_key(key)
            .and_then(|slot| levels.get_mut(slot))
            .map(|level| &mut level.common.world)
        else {
            return;
        };
        let loaded = std::mem::take(&mut world.loaded_chunks);
        if self.common.pack.chunk_context.light.any_dynamic() {
            let dimension =
                sunrise_gameplay_common::game::light_emission::light_emission_dimension(level);
            for &(x, z, _) in &loaded {
                self.ask_level_chunk_light_emission(lp, Some(id), dimension, (x, z));
            }
        }
        for (x, z, new) in loaded {
            self.native_chunk_load(lp, id, [x, z], new);
        }
    }
}

impl crate::game::ServerGame<'_> {
    #[inline(always)]
    fn land_arrivals_in_earlier_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        earlier_levels: &[Dim],
    ) -> bool {
        let mut moved = false;
        for &earlier in earlier_levels {
            if self.has_portal_arrivals(earlier)
                && let Some(id) = LevelId::loaded(lp, self, earlier)
            {
                moved |= self
                    .run_in_level(lp, id, |g, lp| g.land_portal_arrivals(lp))
                    .is_ok();
            }
        }
        moved
    }
}

impl crate::game::ServerGame<'_> {
    /// `Game::tick` as a server runs it for its first level: no window lead, which only the window's `Game` has.
    fn tick_server_first(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        running: bool,
    ) -> Result<()> {
        if !self.common.is_logical_server() {
            return Err("client-role game cannot tick a server level".into());
        }
        if self.server.hold_server {
            return Ok(());
        }
        self.abort_open_transactions(lp);
        self.common.update_interaction_ranges(&mut lp.common);
        self.tick_first_level(lp, running)
    }

    /// `ServerLevel.tick`: advance the world border, then the natural weather cycle.
    fn tick_level_environment(&mut self, lp: &mut crate::game::server_side::ServerTurn, dim: Dim) {
        self.tick_worldborder(lp, dim);
        self.tick_level_weather(lp, dim);
    }

    /// A server's tick of its first active level, with the shared clock and autosave.
    pub(in crate::game) fn tick_first_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        running: bool,
    ) -> Result<()> {
        if !self.common.is_logical_server() {
            return Err("client-role game cannot tick a server level".into());
        }
        // Only a server ticks its own world from here: its players are guests, swapped in for
        // their turns (`as_player`), and the window's player is a client of it.
        self.common.ticks += 1;
        span("mods_inventory_ticks", || self.native_inventory_ticks(lp));
        if running {
            self.tick_level_environment(lp, lp.common.lv.dim());
            self.common.level_data.game_time += 1;
            #[cfg(feature = "net-trace")]
            if let Some(host) = self.server.lan.as_ref() {
                host.hub
                    .lan
                    .shared
                    .set_capture_tick(self.common.level_data.game_time);
            }
        } else if self.common.clock.still() {
            // Under `SUNRISE_STILL` a frozen world's rain and thunder sit at their levels, as a
            // shader pack's smoothed values do, so `/weather rain` shows full rain without
            // stepping the world (and its mobs) through the fade.
            lp.common
                .lv
                .world
                .weather
                .settle_levels(&self.common.level_data.weather);
        }
        // ClientLevel.tick: the sky flash fades in a frozen level too.
        self.tick_weather_effects();
        let _ = span("player_autosaves", || {
            self.finish_player_autosaves(lp, false)
        });
        // MinecraftServer.tickServer's countdown, then autoSave: three
        // hundred seconds of ticks at the rate the server runs at now.
        self.server.ticks_until_autosave -= 1;
        self.common.autosaving = self.server.ticks_until_autosave <= 0;
        if let Some(serving) = &self.server.serving {
            serving.set_saving(self.common.autosaving);
        }
        if self.common.autosaving {
            // MinecraftServer.autoSave keeps its schedule; a refused entity chunk is reported alone.
            continue_past_refusals(
                span("autosave", || self.save_game_with(lp, false)),
                format_args!("the autosave"),
            )?;
            self.server.ticks_until_autosave = self.next_autosave_interval();
            if let Some(serving) = &self.server.serving {
                serving.set_saving(false);
            }
        }
        if running {
            self.advance_clock(lp);
            // `ServerLevel.tickTime`, once the clock has moved on.
            span("scheduled_functions", || self.run_scheduled_functions(lp));
        }
        span("tick_command_extras", || self.tick_command_extras(lp));
        self.tick_world(lp, running)
    }
}

use sunrise_gameplay_common::game::native_hooks::base::GameHooks as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::clocks::ClocksGameExt1 as _;

use sunrise_gameplay_common::game::native_configs::NativeConfigsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;

use sunrise_gameplay_common::game::piston_push::carrying::CarryingGameExt1 as _;

#[allow(dead_code)]
#[path = "level_entry.rs"]
pub(in crate::game) mod level_entry;
#[path = "level_parts.rs"]
pub mod level_parts;

impl Levels {
    /// The registry fault every entry now refuses with.
    pub(in crate::game) fn poisoned(&self) -> Option<&'static str> {
        self.poisoned
    }

    /// Records a registry fault; the first one is kept.
    pub(in crate::game) fn poison(&mut self, why: &'static str) {
        if self.poisoned.is_none() {
            log::error!("level registry poisoned: {why}");
            self.poisoned = Some(why);
        }
    }

    /// The slot that holds `key`'s exact lifetime now, in any non-vacant state.
    pub(in crate::game) fn slot_of_key(&self, key: LevelKey) -> Option<LevelSlotId> {
        let id = *self.by_instance.get(&key.instance)?;
        (self.slot_instance(id)? == key.instance).then_some(id)
    }

    /// The lifetime `key` names while a slot carries it.
    pub(in crate::game) fn life(&self, key: LevelKey) -> Option<&Rc<LevelLife>> {
        self.live(self.slot_of_key(key)?)?.state.life()
    }

    /// Lets one lifecycle step into `instance` while it is opening or closing.
    fn grant_ticket(&mut self, instance: u64, ticket: EntryTicket) -> Option<(u64, EntryTicket)> {
        self.ticket.replace((instance, ticket))
    }

    /// Ends a lifecycle step's ticket, restoring the one it replaced.
    fn end_ticket(&mut self, previous: Option<(u64, EntryTicket)>) {
        self.ticket = previous;
    }

    /// Pins the lifetime `id` names; refused as an entry would be.
    pub(in crate::game) fn pin(
        &mut self,
        lp: &ServerTurn,
        id: LevelId,
    ) -> std::result::Result<LevelPin, NotEntered> {
        level_entry::LevelLocator::check(self, lp, id)?;
        let life = self
            .live(id.slot)
            .and_then(|slot| slot.state.life())
            .cloned()
            .ok_or(NotEntered::Stale)?;
        self.hold(&life).ok_or(NotEntered::Poisoned)
    }

    /// A gameplay pin carrying a hold from the registry's `LevelLives`, so every layer counts on one number.
    fn hold(&mut self, life: &Rc<LevelLife>) -> Option<LevelPin> {
        match self.lives.pin(life.lifetime()) {
            Ok(hold) => Some(LevelPin::new(life, hold)),
            Err(why) => {
                log::error!(
                    "level {}#{} has a slot but no open lifetime: {why}",
                    life.key.dim.id(),
                    life.key.instance
                );
                self.poison("a slot's lifetime is not open in the registry");
                None
            }
        }
    }

    /// Pins `key`'s exact lifetime without a turn: the lease ledger's entry.
    pub(in crate::game) fn pin_key(
        &mut self,
        key: LevelKey,
    ) -> std::result::Result<LevelPin, PinMiss> {
        let slot = self
            .slot_of_key(key)
            .and_then(|id| self.live(id))
            .ok_or(PinMiss::Retired)?;
        match &slot.state {
            SlotState::Faulted { .. } => Err(PinMiss::Faulted),
            SlotState::Vacant { .. } | SlotState::Shell { .. } => Err(PinMiss::Retired),
            SlotState::Home { life, .. } | SlotState::InTurn { life, .. } => {
                if life.is_faulted() {
                    Err(PinMiss::Faulted)
                } else if life.phase() == LifePhase::Retired {
                    Err(PinMiss::Retired)
                } else {
                    let life = Rc::clone(life);
                    self.hold(&life).ok_or(PinMiss::Faulted)
                }
            }
        }
    }

    /// Callback-free and never panics: records the first fault on the lifetime and never moves ownership of installed boxes.
    pub(in crate::game) fn mark_faulted(&mut self, key: LevelKey, fault: SlotFault) -> MarkOutcome {
        let Some(id) = self.slot_of_key(key) else {
            return MarkOutcome::Retired;
        };
        let Some(slot) = self.live_mut(id) else {
            return MarkOutcome::Retired;
        };
        let Some(life) = slot.state.life().cloned() else {
            return MarkOutcome::Retired;
        };
        if !life.record_fault(fault) {
            return MarkOutcome::AlreadyFaulted;
        }
        let generation = slot.state.generation();
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation,
                next_free: None,
            },
        );
        let (state, outcome) = match state {
            SlotState::Home { record, life, .. } => (
                SlotState::Faulted {
                    generation,
                    life,
                    record: Some(record),
                },
                MarkOutcome::MarkedParked,
            ),
            in_turn @ (SlotState::InTurn { .. } | SlotState::Shell { record: None, .. }) => {
                (in_turn, MarkOutcome::MarkedInstalled)
            }
            other => (other, MarkOutcome::MarkedParked),
        };
        slot.state = state;
        outcome
    }

    /// The hub row of the record parked in `key`'s slot; none while the turn holds the level's boxes.
    fn parked_hub_row(&self, key: LevelKey) -> Option<sunrise_sim::lan::hub::levels::HubLevelId> {
        let id = self.slot_of_key(key)?;
        match &self.live(id)?.state {
            SlotState::Home { record, .. }
            | SlotState::Faulted {
                record: Some(record),
                ..
            }
            | SlotState::Shell {
                record: Some(record),
                ..
            } => record.server.hub_level,
            _ => None,
        }
    }

    /// The only accessor that reaches a faulted slot's record: stop finishes its unset close steps through it.
    pub(in crate::game) fn faulted_parts_mut(
        &mut self,
        key: LevelKey,
        _stop: &StopTicket,
    ) -> Option<level_parts::LevelPartsMut<'_>> {
        let id = self.slot_of_key(key)?;
        match &mut self.live_mut(id)?.state {
            SlotState::Faulted {
                record: Some(record),
                ..
            } => Some(level_parts::LevelPartsMut {
                dim: key.dim,
                common: &mut record.common,
                server: &mut record.server,
            }),
            _ => None,
        }
    }

    /// Takes the parked root shell out of the slab at depth 0 and retires its lifetime; the caller drops the record and retires its save.
    pub(in crate::game) fn evict_shell(
        &mut self,
    ) -> std::result::Result<Option<LevelRecord>, Busy> {
        if self.depth != 0 {
            return Ok(None);
        }
        let Some(position) = self.slots.iter().position(|slot| {
            matches!(
                slot.state,
                SlotState::Shell {
                    record: Some(_),
                    ..
                }
            ) && self.turn.is_none_or(|turn| turn.index != slot.index)
        }) else {
            return Ok(None);
        };
        let Some(life) = self.slots[position].state.life().cloned() else {
            return Ok(None);
        };
        match self.retire_life(&life) {
            Ok(()) => {}
            Err(CloseRefused::Busy { .. }) => return Err(Busy),
            Err(CloseRefused::NotOpen) => {
                self.poison("a shell's lifetime is not open in the registry")
            }
        }
        let next_free = self.free;
        let slot = &mut self.slots[position];
        let id = LevelSlotId {
            index: slot.index,
            generation: slot.state.generation(),
        };
        let next_gen = id
            .generation
            .checked_add(1)
            .expect("level slot generations exhausted");
        let dim = slot.dim;
        let SlotState::Shell {
            record: Some(record),
            ..
        } = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation: next_gen,
                next_free,
            },
        )
        else {
            unreachable!("found a parked shell above");
        };
        self.by_instance.remove(&life.key.instance);
        self.free = Some(id.index);
        self.unindex_slot(dim);
        if self.root == Some(id) {
            self.root = None;
        }
        self.reorder();
        Ok(Some(record))
    }

    /// Stop's root path: the installed root becomes the one shell; its boxes land in it when the turn is released.
    fn shell_installed_root(&mut self) -> std::result::Result<(), Busy> {
        let Some(turn) = self.turn else {
            return Err(Busy);
        };
        if self.depth != 0 {
            return Err(Busy);
        }
        let Some(slot) = self.live_mut(turn) else {
            return Err(Busy);
        };
        let generation = slot.state.generation();
        let state = std::mem::replace(
            &mut slot.state,
            SlotState::Vacant {
                generation,
                next_free: None,
            },
        );
        slot.state = match state {
            SlotState::InTurn { life, .. } => SlotState::Shell {
                generation,
                life,
                record: None,
            },
            other => {
                slot.state = other;
                return Err(Busy);
            }
        };
        Ok(())
    }
}

#[cfg(test)]
#[path = "level_open_tests.rs"]
mod level_open_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_sim::turn_changes::ConsumerId;

    fn dirty_test_chunk(lp: &mut crate::game::server_side::ServerTurn) {
        let chunk = sunrise_level::chunk::Chunk::with_layout(0, 0, lp.common.lv.world.layout());
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
        lp.common.lv.world.modified.insert((0, 0));
    }

    fn queue_unencodable_entity_record(save: &SaveDir) {
        use sunrise_core::nbt::{DISK_WRITE_NESTING_GUARD, Tag};
        let invalid =
            (0..=DISK_WRITE_NESTING_GUARD).fold(Tag::Int(0), |nested, _| Tag::List(vec![nested]));
        save.save_entities_later(vec![((2, 0), vec![invalid])])
            .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn save_all_succeeds_after_reported_failures_in_multiple_levels() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_sim::save::{Level, LevelShape};
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let root = tempfile::tempdir().unwrap();
                    game.server.session.install_fixture_root(root.path());
                    lp.lv.save.0 = Arc::new(SaveDir::new(
                        root.path().to_path_buf(),
                        LevelShape::OVERWORLD,
                        Some(Default::default()),
                    ));
                    game.level.name = "saved despite two refused records".into();
                    let mut folders = Vec::new();
                    for dim in [Dim::Nether, Dim::End, Dim::Overworld] {
                        game.set_root_dim(lp, dim).unwrap();
                        dirty_test_chunk(lp);
                        folders.push((dim, lp.lv.save.0.root.clone(), lp.lv.save.0.shape));
                        if dim != Dim::End {
                            queue_unencodable_entity_record(&lp.lv.save.0);
                        }
                    }
                    assert_eq!(
                        game.save_all_reply(lp).translation_key(),
                        Some("commands.save.success")
                    );
                    assert_eq!(lp.lv.save.0.record_save_failures(), 2);
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    assert_eq!(
                        Level::read(root.path()).unwrap().name,
                        "saved despite two refused records"
                    );
                    for (_, folder, shape) in folders {
                        assert!(
                            SaveDir::new(folder.clone(), shape, None)
                                .raw_chunk(0, 0)
                                .is_some(),
                            "{} was not written",
                            folder.display()
                        );
                    }
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_idle_level_closes_after_reporting_a_record_failure() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{RuntimeGenerator, RuntimeLevel};
        use sunrise_sim::save::LevelShape;
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::levels::tests::an_idle_level_closes_after_reporting_a_record_failure",
            || {
                mod_platform::testing::with_mods(Vec::new().into(), || {
                    with_game(|game| {
                        game.with_turn(|game, lp| {
                            let root = tempfile::tempdir().unwrap();
                            game.server.session.install_fixture_root(root.path());
                            lp.lv.save.0 = Arc::new(SaveDir::new(
                                root.path().to_path_buf(),
                                LevelShape::OVERWORLD,
                                Some(Default::default()),
                            ));
                            let id = "test_idle:record_failure";
                            let flat =
                                RuntimeLevel::new("minecraft:overworld", RuntimeGenerator::Flat, 1);
                            game.runtime_level_open(id, flat).unwrap();
                            game.apply_runtime_levels(lp);
                            assert!(game.runtime_level_is_open(id));
                            let custom = Dim::extra(id).unwrap();
                            game.set_root_dim(lp, custom).unwrap();
                            dirty_test_chunk(lp);
                            queue_unencodable_entity_record(&lp.lv.save.0);
                            let disk =
                                SaveDir::new(lp.lv.save.0.root.clone(), lp.lv.save.0.shape, None);
                            game.set_root_dim(lp, Dim::Overworld).unwrap();
                            game.close_parked_level(lp, custom).unwrap();
                            assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                            assert!(!game.server.levels.0.is_home(custom));
                            assert_eq!(lp.lv.save.0.record_save_failures(), 1);
                            assert!(disk.raw_chunk(0, 0).is_some());
                        });
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_panicking_destructor_of_a_closed_level_still_retires_its_save_and_unpublishes_it() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{RuntimeGenerator, RuntimeLevel};
        use sunrise_sim::save::{LevelShape, SaveClosed};
        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("parked drop");
            }
        }
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::levels::tests::a_panicking_destructor_of_a_closed_level_still_retires_its_save_and_unpublishes_it",
            || {
                mod_platform::testing::with_mods(Vec::new().into(), || {
                    with_game(|game| {
                        let panic_key =
                            sunrise_mod_runtime::attachments::CheckedAttachmentType::new(
                                sunrise_mod_runtime::attachments::AttachmentType {
                                    namespace: "test",
                                    name: "closed_level_drop_panic",
                                    default: || PanicOnDrop,
                                    codec: None,
                                    copy_on_death: false,
                                    sync_codec: None,
                                },
                            )
                            .unwrap();
                        game.with_turn(|game, lp| {
                            let root = tempfile::tempdir().unwrap();
                            game.server.session.install_fixture_root(root.path());
                            lp.lv.save.0 = Arc::new(SaveDir::new(
                                root.path().to_path_buf(),
                                LevelShape::OVERWORLD,
                                Some(Default::default()),
                            ));
                            let id = "test_drop:panic";
                            let flat =
                                RuntimeLevel::new("minecraft:overworld", RuntimeGenerator::Flat, 1);
                            game.runtime_level_open(id, flat).unwrap();
                            game.apply_runtime_levels(lp);
                            let custom = Dim::extra(id).unwrap();
                            game.set_root_dim(lp, custom).unwrap();
                            lp.common.lv.world.attachments.unbind_index();
                            panic_key
                                .set(
                                    &mut lp.common.lv.world.attachments,
                                    sunrise_mod_runtime::attachments::Holder::Level,
                                    PanicOnDrop,
                                )
                                .unwrap();
                            game.set_root_dim(lp, Dim::Overworld).unwrap();
                            let save = game
                                .server
                                .levels
                                .0
                                .home(custom)
                                .map(|level| &level.server.save.0)
                                .unwrap()
                                .clone();
                            game.runtime_level_unload(lp, id).unwrap();

                            let unload =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    game.apply_runtime_levels(lp)
                                }));

                            let payload = unload.expect_err("the destructor panicked");
                            assert_eq!(
                                payload.downcast_ref::<&str>().copied(),
                                Some("parked drop")
                            );
                            let refused = save.save_entities(Vec::new()).unwrap_err();
                            assert!(refused.downcast_ref::<SaveClosed>().is_some());
                            assert!(!game.runtime_level_is_open(id));
                            assert!(Dim::extra(id).is_none());
                        });
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn idle_eviction_keeps_the_refused_column_and_retires_its_neighbor() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{ChunkUnloadEvent, EntitiesUnloadEvent, Hooks, ModEntry, ServerHost};
        use std::sync::Mutex;
        use sunrise_core::nbt::{DISK_WRITE_NESTING_GUARD, Tag};
        use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
        use sunrise_items::items::ItemStack;
        use sunrise_level::chunk::Chunk;

        if run_fresh_cases(
            "game::server_side::levels::tests::idle_eviction_keeps_the_refused_column_and_retires_its_neighbor",
            "SUNRISE_IDLE_EVICTION_WRITE_CASE",
            &["refused-entities"],
        ) {
            return;
        }

        #[derive(Debug, PartialEq)]
        enum Notice {
            Chunk([i32; 2]),
            Entities([i32; 2], usize),
        }
        struct Log(Arc<Mutex<Vec<Notice>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Log {
            fn chunk_unload(&self, _: &mut dyn ServerHost, event: &mut ChunkUnloadEvent<'_>) {
                if event.dimension == "minecraft:the_nether" {
                    self.0.lock().unwrap().push(Notice::Chunk(event.chunk));
                }
            }
            fn entities_unload(&self, _: &mut dyn ServerHost, event: &mut EntitiesUnloadEvent<'_>) {
                if event.dimension == "minecraft:the_nether" {
                    self.0
                        .lock()
                        .unwrap()
                        .push(Notice::Entities(event.chunk, event.count));
                }
            }
        }
        let notices = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![ModEntry::new(
                "idle_eviction",
                Box::new(Log(notices.clone())),
            )]
            .into(),
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        let root = tempfile::tempdir().unwrap();
                        game.server.session.install_fixture_root(root.path());
                        game.set_root_dim(lp, Dim::Nether).unwrap();
                        for (x, item) in [(0, "minecraft:diamond"), (1, "minecraft:gold_ingot")] {
                            let chunk =
                                Arc::new(Chunk::with_layout(x, 0, lp.common.lv.world.layout()));
                            lp.common.lv.world.chunks.insert((x, 0), chunk);
                            lp.common.lv.world.modified.insert((x, 0));
                            game.spawn_item(
                                lp,
                                ItemStack {
                                    item: item.into(),
                                    count: 1,
                                    damage: 0,
                                    extra: None,
                                },
                                [f64::from(x * 16) + 0.5, 64.0, 0.5],
                                [0.0; 3],
                                0,
                            );
                        }
                        let previous = Tag::compound([("marker", Tag::Int(47))]);
                        lp.lv
                            .save
                            .0
                            .save_entities(vec![((0, 0), vec![previous.clone()])])
                            .unwrap();
                        let invalid = (0..=DISK_WRITE_NESTING_GUARD)
                            .fold(Tag::Int(0), |nested, _| Tag::List(vec![nested]));
                        game.spawn_loaded_entity(lp, (0, 0), invalid);
                        let disk =
                            SaveDir::new(lp.lv.save.0.root.clone(), lp.lv.save.0.shape, None);
                        game.set_root_dim(lp, Dim::Overworld).unwrap();
                        game.evict_idle_level_chunks(lp, Dim::Nether).unwrap();
                        game.set_root_dim(lp, Dim::Nether).unwrap();
                        assert!(lp.common.lv.world.chunks.contains_key(&(0, 0)));
                        assert!(lp.common.lv.world.modified.contains(&(0, 0)));
                        assert!(!lp.common.lv.world.chunks.contains_key(&(1, 0)));
                        assert!(!lp.common.lv.world.modified.contains(&(1, 0)));
                        let items: Vec<_> = lp.common.lv.store.iter_live_keys().collect();
                        assert_eq!(items.len(), 1);
                        assert_eq!(
                            lp.common
                                .lv
                                .bodies
                                .items
                                .get(items[0])
                                .unwrap()
                                .stack
                                .item
                                .as_ref(),
                            "minecraft:diamond"
                        );
                        assert_eq!(disk.load_entities(0, 0).unwrap(), [previous]);
                        let neighbor = disk.load_entities(1, 0).unwrap();
                        assert_eq!(neighbor.len(), 1);
                        assert_eq!(
                            neighbor[0].get("Item").and_then(|item| item.get("id")),
                            Some(&Tag::String("minecraft:gold_ingot".into()))
                        );
                        assert!(disk.raw_chunk(1, 0).is_some());
                    });
                })
            },
        );
        assert_eq!(
            *notices.lock().unwrap(),
            [Notice::Chunk([1, 0]), Notice::Entities([1, 0], 1)]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn destructive_entity_snapshot_captures_rows_before_section_eviction() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use std::collections::HashSet;
        use sunrise_items::items::ItemStack;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.spawn_item(
                    lp,
                    ItemStack::new("minecraft:diamond", 1),
                    [0.5, 64.0, 0.5],
                    [0.0; 3],
                    0,
                );
                let (_, item) = lp
                    .common
                    .lv
                    .store
                    .iter_live_bases()
                    .next()
                    .expect("the item");
                let uuid = item.uuid;
                let sections = game.entity_chunks(lp, &HashSet::from([(0, 0)]), true);
                assert_eq!(sections.len(), 1);
                let (chunk, records) = &sections[0];
                assert_eq!(*chunk, (0, 0));
                assert_eq!(records.len(), 1);
                assert_eq!(sunrise_sim::entity_nbt::uuid(&records[0]), Some(uuid));
                assert_eq!(lp.common.lv.store.live_count(), 0);
                assert!(
                    lp.common
                        .lv
                        .store
                        .by_uuid(sunrise_sim::store::base::uuid_to_u128(uuid))
                        .is_none()
                );
            });
        });
    }

    #[test]
    fn exact_level_addresses_belong_to_one_registry_and_incarnation() {
        let mut levels = Levels::default();
        let other = Levels::default();
        let dim = Dim::Overworld;
        levels.claim_in_turn(dim, 1);
        let old = levels
            .locate_open(dim, None, LevelKey { dim, instance: 1 })
            .unwrap();
        assert!(matches!(
            levels.locate_exact(old, None, LevelKey { dim, instance: 1 }),
            Some(LevelResidence::Installed)
        ));
        assert!(
            other
                .locate_exact(old, None, LevelKey { dim, instance: 1 })
                .is_none()
        );
        levels.close_incarnation(dim);
        assert!(
            levels
                .locate_exact(old, None, LevelKey { dim, instance: 1 })
                .is_none()
        );
        levels.open_incarnation(dim);
        let opened = levels
            .locate_open(dim, None, LevelKey { dim, instance: 1 })
            .unwrap();
        assert_ne!(old, opened);
        assert!(
            levels
                .locate_exact(old, None, LevelKey { dim, instance: 1 })
                .is_none()
        );
        levels.clear();
        assert!(
            levels
                .locate_exact(opened, None, LevelKey { dim, instance: 1 })
                .is_none()
        );
    }

    #[test]
    fn levels_clear_retires_the_level_order() {
        let mut levels = Levels::default();
        levels.announce(Dim::Nether);
        assert!(!levels.order.is_empty());
        levels.clear();
        assert!(levels.order.is_empty());
        assert_eq!(levels.home_count(), 0);
    }

    #[test]
    fn idle_maintenance_respects_pause() {
        // Server pause skips resting-level maintenance; unpaused ticks (including `/tick freeze`) still run it.
        assert!(!should_run_idle_maintenance(true));
        assert!(should_run_idle_maintenance(false));
    }

    fn slab_snapshot(
        levels: &Levels,
    ) -> (Vec<(Dim, u8, u32, u32)>, Option<LevelSlotId>, u32, Vec<u32>) {
        let slots = levels
            .slots
            .iter()
            .map(|slot| {
                let tag = match slot.state {
                    SlotState::Vacant { .. } => 0,
                    SlotState::Home { .. } => 1,
                    SlotState::InTurn { .. } => 2,
                    SlotState::Shell { .. } => 3,
                    SlotState::Faulted { .. } => 4,
                };
                (slot.dim, tag, slot.state.generation(), slot.pins)
            })
            .collect();
        (slots, levels.turn, levels.depth, levels.positions.clone())
    }

    fn park_as_shell(levels: &mut Levels, slot: LevelSlotId) {
        let parked = levels.live_mut(slot).expect("a live slot");
        let dim = parked.dim;
        let generation = parked.state.generation();
        let vacant = SlotState::Vacant {
            generation,
            next_free: None,
        };
        let SlotState::Home { record, life, .. } = std::mem::replace(&mut parked.state, vacant)
        else {
            panic!("a parked level");
        };
        parked.state = SlotState::Shell {
            generation,
            life,
            record: Some(record),
        };
        if let Some(index) = levels.order.iter().position(|&level| level == dim) {
            levels.retire_at(index);
        }
    }

    fn fixture_level(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> LevelSlotId {
        game.test_admit(
            lp,
            crate::game::server_side::admission::LevelChoice::fixture(dim),
        )
        .slot
    }

    #[test]
    #[ignore = "daily"]
    fn begin_on_a_stale_or_shell_id_changes_nothing() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let nether_slot = game.server.levels.0.slot(Dim::Nether).unwrap();
                let stale_slot = LevelSlotId {
                    index: nether_slot.index,
                    generation: nether_slot.generation + 1,
                };
                let oob_slot = LevelSlotId {
                    index: 99,
                    generation: 0,
                };
                let before = slab_snapshot(&game.server.levels.0);
                assert_eq!(
                    game.server.levels.0.begin(stale_slot).err(),
                    Some(NotEntered::Stale)
                );
                assert_eq!(
                    game.server.levels.0.begin(oob_slot).err(),
                    Some(NotEntered::Stale)
                );
                assert_eq!(slab_snapshot(&game.server.levels.0), before);

                park_as_shell(&mut game.server.levels.0, nether_slot);
                let before_shell = slab_snapshot(&game.server.levels.0);
                assert_eq!(
                    game.server.levels.0.begin(nether_slot).err(),
                    Some(NotEntered::ShellLevel)
                );
                assert_eq!(slab_snapshot(&game.server.levels.0), before_shell);
                assert_eq!(game.test_evict_shell().ok(), Some(true));
                assert!(game.server.levels.0.slot(Dim::Nether).is_none());
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn run_in_level_a_b_a_keeps_sentinels_and_rests_every_slot() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let a = LevelId::loaded(lp, game, Dim::Overworld).unwrap();
                let b = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let overworld = lp.common.lv.store.instance();
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let discontinuities = lp.common.lv.store.turn_changes().discontinuity_count();
                lp.lv.lid_openers.insert((1, 0, 0), 11);
                game.run_in_level(lp, b, |g, lp| {
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    let nether = lp.common.lv.store.instance();
                    assert_ne!(nether, overworld);
                    assert_eq!(lp.common.lv.store.turn_changes().level(), Some(nether));
                    assert_eq!(g.server.levels.0.depth, 1);
                    assert!(g.server.levels.0.is_pinned(Dim::Overworld));
                    lp.lv.lid_openers.insert((2, 0, 0), 22);
                    g.run_in_level(lp, a, |g, lp| {
                        assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                        assert_eq!(g.server.levels.0.depth, 2);
                        assert!(g.server.levels.0.is_pinned(Dim::Nether));
                        assert_eq!(lp.lv.lid_openers.get(&(1, 0, 0)), Some(&11));
                        lp.lv.lid_openers.insert((3, 0, 0), 33);
                    })
                    .unwrap();
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    assert_eq!(g.server.levels.0.depth, 1);
                    assert_eq!(lp.lv.lid_openers.get(&(2, 0, 0)), Some(&22));
                })
                .unwrap();
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                assert_eq!(game.server.levels.0.depth, 0);
                assert_eq!(lp.lv.lid_openers.get(&(1, 0, 0)), Some(&11));
                assert_eq!(lp.lv.lid_openers.get(&(3, 0, 0)), Some(&33));
                let feed = lp.common.lv.store.turn_changes();
                assert_eq!(feed.level(), Some(overworld));
                assert_eq!(feed.discontinuity_count(), discontinuities);
                assert!(!feed.consumer_needs_rebuild(ConsumerId::Seen));
                assert_eq!(
                    game.server
                        .levels
                        .0
                        .home(Dim::Nether)
                        .unwrap()
                        .server
                        .lid_openers
                        .get(&(2, 0, 0)),
                    Some(&22)
                );
            });
            game.server.levels.0.assert_at_rest().unwrap();
            assert!(game.server.levels.0.is_home(Dim::Overworld));
            assert!(game.server.levels.0.is_home(Dim::Nether));
            assert!(game.server.levels.0.slots.iter().all(|s| s.pins == 0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_panic_at_depth_two_restores_the_root_and_every_pin() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::End).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let end = LevelId::loaded(lp, game, Dim::End).unwrap();
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = game.run_in_level(lp, nether, |g, lp| {
                        let _ = g.run_in_level(lp, end, |_, _| panic!("depth two"));
                    });
                }));
                assert_eq!(
                    panicked
                        .expect_err("inner scope panicked")
                        .downcast_ref::<&str>()
                        .copied(),
                    Some("depth two")
                );
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                assert_eq!(game.server.levels.0.depth, 0);
                assert!(game.server.levels.0.slots.iter().all(|s| s.pins == 0));
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn close_of_a_pinned_or_turn_level_is_busy_and_changes_nothing() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let ow_slot = game.server.levels.0.slot(Dim::Overworld).unwrap();
                let nether_slot = game.server.levels.0.slot(Dim::Nether).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let snap_turn = slab_snapshot(&game.server.levels.0);
                assert!(matches!(game.server.levels.0.close(ow_slot), Err(Busy)));
                assert_eq!(slab_snapshot(&game.server.levels.0), snap_turn);

                game.run_in_level(lp, nether, |g, _| {
                    let snap_pinned = slab_snapshot(&g.server.levels.0);
                    assert!(matches!(g.server.levels.0.close(ow_slot), Err(Busy)));
                    assert!(matches!(g.server.levels.0.close(nether_slot), Err(Busy)));
                    assert_eq!(slab_snapshot(&g.server.levels.0), snap_pinned);
                })
                .unwrap();

                game.native_level_closed(lp, Dim::Nether);
                assert!(game.server.levels.0.close(nether_slot).is_ok());
                assert!(game.server.levels.0.slot(Dim::Nether).is_none());

                // Wrapper-level Busy: active or pinned custom level runs no save/unload and skips `then`.
                let root = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(root.path());
                let custom_name = "test_busy:close";
                let flat = mod_api::RuntimeLevel::new(
                    "minecraft:overworld",
                    mod_api::RuntimeGenerator::Flat,
                    1,
                );
                game.runtime_level_open(custom_name, flat).unwrap();
                game.apply_runtime_levels(lp);
                let custom = Dim::extra(custom_name).unwrap();
                let custom_id = LevelId::loaded(lp, game, custom).unwrap();
                let ow_id = LevelId::loaded(lp, game, Dim::Overworld).unwrap();
                let mut then_calls = 0usize;
                game.run_in_level(lp, custom_id, |g, lp| {
                    let active_close = g.close_parked_level_then(lp, custom, |_| {
                        then_calls += 1;
                    });
                    assert!(matches!(active_close, Err(CloseFailure::Busy)));
                    assert_eq!(then_calls, 0);
                    assert!(g.server.levels.0.slot(custom).is_some());
                    assert!(g.server.levels.0.order.contains(&custom));
                    g.run_in_level(lp, ow_id, |g, lp| {
                        let pinned_close = g.close_parked_level_then(lp, custom, |_| {
                            then_calls += 1;
                        });
                        assert!(matches!(pinned_close, Err(CloseFailure::Busy)));
                        assert_eq!(then_calls, 0);
                        assert!(g.server.levels.0.slot(custom).is_some());
                        assert!(g.server.levels.0.order.contains(&custom));
                    })
                    .unwrap();
                })
                .unwrap();
                let resting_close = game.close_parked_level_then(lp, custom, |_| {
                    then_calls += 1;
                });
                assert!(resting_close.is_ok());
                assert_eq!(then_calls, 1);
                assert!(game.server.levels.0.slot(custom).is_none());
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_stale_id_after_close_is_not_the_next_occupant() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let old_slot = fixture_level(game, lp, Dim::Nether);
                let old_id = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let _closed = game.server.levels.0.close(old_slot).unwrap();
                let reused_slot = fixture_level(game, lp, Dim::End);
                assert_eq!(reused_slot.index, old_slot.index);
                assert_ne!(reused_slot.generation, old_slot.generation);
                assert!(game.server.levels.0.get(old_slot).is_none());
                assert!(game.server.levels.0.get_mut(old_slot).is_none());
                assert_eq!(
                    game.server.levels.0.begin(old_slot).err(),
                    Some(NotEntered::Stale)
                );
                assert_eq!(
                    game.run_in_level(lp, old_id, |_, _| ()),
                    Err(NotEntered::Stale)
                );
                assert!(game.server.levels.0.get(reused_slot).is_some());

                // A whole-registry clear at depth 0 invalidates every pre-clear LevelSlotId, including gen 0.
                game.server.levels.0.clear();
                let post_clear = fixture_level(game, lp, Dim::Nether);
                assert_eq!(post_clear.index, reused_slot.index);
                assert!(post_clear.generation > reused_slot.generation);
                for stale in [old_slot, reused_slot] {
                    assert!(game.server.levels.0.get(stale).is_none());
                    assert!(game.server.levels.0.get_mut(stale).is_none());
                    assert_eq!(
                        game.server.levels.0.begin(stale).err(),
                        Some(NotEntered::Stale)
                    );
                    assert!(matches!(game.server.levels.0.close(stale), Err(Busy)));
                }
                assert!(game.server.levels.0.get(post_clear).is_some());
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn set_root_level_inside_a_scope_is_refused() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::End).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let end = LevelId::loaded(lp, game, Dim::End).unwrap();
                let outcome = game
                    .run_in_level(lp, nether, |g, lp| {
                        let clear_outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                g.server.levels.0.clear()
                            }));
                        assert!(
                            clear_outcome.is_err(),
                            "Levels::clear inside a scope must panic before detaching records"
                        );
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            g.set_root_level(lp, end)
                        }))
                    })
                    .unwrap();
                if cfg!(debug_assertions) {
                    assert!(
                        outcome.is_err(),
                        "set_root_level inside a scope must trip debug_assert"
                    );
                } else {
                    assert_eq!(outcome.unwrap(), Err(NotEntered::Stale));
                }
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn iter_home_preserves_rank_then_insertion_order_across_slot_reuse() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let unannounced = |game: &mut crate::game::ServerGame<'_>, dim: Dim| {
                    let record = game.open_level(lp, dim).unwrap();
                    game.server.levels.0.insert(record).ok().expect("insert")
                };
                let nether_slot = unannounced(game, Dim::Nether);
                let _end_slot = unannounced(game, Dim::End);
                let _closed = game.server.levels.0.close(nether_slot).unwrap();
                let reused = unannounced(game, Dim::Nether);
                assert_eq!(reused.index, nether_slot.index);
                let dims: Vec<_> = game.server.levels.0.iter_home().map(|(d, _)| d).collect();
                let dims_mut: Vec<_> = game
                    .server
                    .levels
                    .0
                    .iter_home_mut()
                    .map(|(d, _)| d)
                    .collect();
                assert_eq!(dims, vec![Dim::End, Dim::Nether]);
                assert_eq!(dims_mut, vec![Dim::End, Dim::Nether]);

                game.server.levels.0.announce(Dim::Nether);
                let ranked: Vec<_> = game.server.levels.0.iter_home().map(|(d, _)| d).collect();
                let ranked_mut: Vec<_> = game
                    .server
                    .levels
                    .0
                    .iter_home_mut()
                    .map(|(d, _)| d)
                    .collect();
                assert_eq!(ranked, vec![Dim::Nether, Dim::End]);
                assert_eq!(ranked_mut, vec![Dim::Nether, Dim::End]);
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_scope_swaps_boxes_and_runs_nothing_else() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::native_detached_generation::tests::make_flat_terrain;
        use sunrise_world::food::Difficulty;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let terrain = make_flat_terrain(game);
                game.server
                    .levels
                    .0
                    .home(Dim::Nether)
                    .unwrap()
                    .common
                    .end
                    .set_locator(Some(Arc::clone(&terrain)));

                game.common.level_data.health_rules.difficulty = Difficulty::Normal;
                let initial = game
                    .run_in_level(lp, nether, |g, lp| {
                        g.share_spawn_conditions(lp);
                        (g.difficulty_id(lp) as u8, g.common.day_time(&lp.common.lv))
                    })
                    .unwrap();
                assert_eq!(terrain.spawn_conditions(), initial);
                assert_eq!(initial.0, 2);

                game.common.level_data.health_rules.difficulty = Difficulty::Hard;
                game.run_in_level(lp, nether, |g, lp| {
                    assert_eq!(terrain.spawn_conditions(), initial);
                    g.share_spawn_conditions(lp);
                    assert_eq!(
                        terrain.spawn_conditions(),
                        (3, g.common.day_time(&lp.common.lv))
                    );
                })
                .unwrap();
                assert_eq!(terrain.spawn_conditions().0, 3);
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn assert_at_rest_checks_pins_in_every_build() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|_, _| ());
            let index = game.server.levels.0.slot(Dim::Overworld).unwrap().index;
            let position = game.server.levels.0.positions[index as usize] as usize;
            assert!(matches!(
                game.server.levels.0.slots[position].state,
                SlotState::Home { .. }
            ));

            game.server.levels.0.slots[position].pins = 1;
            let fault = game
                .server
                .levels
                .0
                .assert_at_rest()
                .expect_err("pinned slot must fail assert_at_rest");
            assert!(
                fault.to_string().contains("pins at rest"),
                "unexpected fault: {fault}"
            );

            game.server.levels.0.slots[position].pins = 0;
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    fn spawn_level_tick_boat(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> u32 {
        use crate::game::server_side::lan_entities::commit_next_entity_id;
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::boats_common::Boat;
        use sunrise_sim::store::{base::DEFAULT_MAX_AIR, base::EntityBase, cold::ColdBase};
        let at = Vec3::new(0.5, 64.0, 0.5);
        let id = commit_next_entity_id(&mut game.server.next_entity);
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::OAK_BOAT,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_boat(lp, base, ColdBase::new(), Boat::new("oak".into(), at, 0.0));
        id
    }

    #[test]
    fn a_level_tick_scope_or_an_active_drain_fails_rest() {
        let mut levels = Levels {
            level_tick_depth: Some(0),
            ..Levels::default()
        };
        assert!(matches!(
            levels.assert_at_rest(),
            Err(RestFault::Registry(
                "a turn ended with an active level tick scope"
            ))
        ));
        levels.level_tick_depth = None;
        levels.set_draining_transfers(true);
        assert!(matches!(
            levels.assert_at_rest(),
            Err(RestFault::Registry("a turn ended while draining transfers"))
        ));
        levels.set_draining_transfers(false);
        assert!(matches!(
            levels.assert_at_rest(),
            Err(RestFault::Registry(
                "a turn ended without putting its level to rest"
            ))
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_tick_frame_closes_only_its_own_scopes() {
        use crate::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let overworld = LevelId::loaded(lp, game, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                game.run_level_tick(lp, overworld, |g, lp| {
                    assert_eq!(g.server.levels.0.depth(), 0);
                    assert_eq!(g.server.levels.0.level_tick_depth(), Some(0));
                    assert!(g.level_tick_open_scopes(lp).is_closed());
                })
                .unwrap();
                assert_eq!(game.server.levels.0.level_tick_depth(), None);
                game.run_level_tick(lp, nether, |g, lp| {
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    assert_eq!(g.server.levels.0.depth(), 1);
                    assert_eq!(g.server.levels.0.level_tick_depth(), Some(1));
                    assert!(!g.open_scopes(lp).is_closed());
                    assert!(g.level_tick_open_scopes(lp).is_closed());
                    g.run_in_level(lp, overworld, |g, lp| {
                        assert_eq!(g.server.levels.0.level_tick_depth(), Some(1));
                        assert!(!g.level_tick_open_scopes(lp).is_closed());
                    })
                    .unwrap();
                    assert!(g.level_tick_open_scopes(lp).is_closed());
                    let pin = g
                        .server
                        .levels
                        .0
                        .pin_lifetime(lp.common.lv.store.lifetime())
                        .expect("the installed level is open");
                    lp.common.lv.store.begin_host_scope_pinned(pin);
                    assert!(!g.level_tick_open_scopes(lp).is_closed());
                    assert!(
                        lp.common
                            .lv
                            .store
                            .abort_host_scope(g.server.levels.0.directory_mut())
                            .is_some()
                    );
                    assert!(g.level_tick_open_scopes(lp).is_closed());
                    let player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut g.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: 1,
                            uuid: 123,
                            entity_id: 20,
                            fake: false,
                            name: "guest".into(),
                        },
                    )
                    .unwrap();
                    let ticket = g.server.players.enter(player, lp, Dim::Nether).unwrap();
                    assert!(!g.level_tick_open_scopes(lp).is_closed());
                    assert!(g.server.players.exit(ticket, lp).is_ok());
                    assert!(g.server.players.retire(player).is_ok());
                    assert!(g.level_tick_open_scopes(lp).is_closed());
                })
                .unwrap();
                assert_eq!(game.server.levels.0.depth(), 0);
                assert_eq!(game.server.levels.0.level_tick_depth(), None);
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_tick_drain_moves_a_boat_and_refuses_to_reenter() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::transfer::set_next_transit_publish_hook;
        use std::cell::Cell;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let overworld = LevelId::loaded(lp, game, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                let boats_before = lp.common.lv.bodies.boats.iter().count();
                let ran = Rc::new(Cell::new(false));
                let seen = Rc::clone(&ran);
                game.run_level_tick(lp, nether, |g, lp| {
                    let boat = spawn_level_tick_boat(g, lp);
                    assert!(g.teleport_to_level(
                        lp,
                        Target::Boat(boat),
                        Dim::Overworld,
                        [1.5, 70.0, 1.5],
                        None,
                    ));
                    set_next_transit_publish_hook(move |g, lp| {
                        assert!(g.server.levels.0.is_draining_transfers());
                        let depth = g
                            .run_in_level(lp, overworld, |g, _| g.server.levels.0.depth())
                            .unwrap();
                        assert_eq!(depth, 2);
                        let outer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            g.drain_transfers(lp)
                        }));
                        assert_eq!(
                            panic_text(&*outer.expect_err("an outer drain re-entered")),
                            "transfers cannot re-enter drain while a drain is active"
                        );
                        let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            g.drain_transfers_at_level_tick(lp)
                        }));
                        assert_eq!(
                            panic_text(&*inner.expect_err("a level-tick drain re-entered")),
                            "transfers cannot re-enter drain while a drain is active"
                        );
                        assert!(g.server.levels.0.is_draining_transfers());
                        seen.set(true);
                    });
                    g.drain_transfers_at_level_tick(lp);
                    assert!(!g.server.levels.0.is_draining_transfers());
                    assert!(g.server.levels.0.transfer_boundary().is_empty());
                    assert_eq!(lp.common.lv.bodies.boats.iter().count(), 0);
                })
                .unwrap();
                assert!(ran.get());
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                assert_eq!(lp.common.lv.bodies.boats.iter().count(), boats_before + 1);
            });
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_panicking_level_tick_or_drain_leaves_the_registry_at_rest() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::transfer::set_next_transit_publish_hook;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                let overworld = LevelId::loaded(lp, game, Dim::Overworld).unwrap();
                let nether = LevelId::loaded(lp, game, Dim::Nether).unwrap();
                for id in [overworld, nether] {
                    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = game.run_level_tick(lp, id, |_, _| panic!("level tick"));
                    }));
                    assert_eq!(
                        panic_text(&*panicked.expect_err("the level tick panicked")),
                        "level tick"
                    );
                    assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                    assert_eq!(game.server.levels.0.depth(), 0);
                    assert_eq!(game.server.levels.0.level_tick_depth(), None);
                }
                let faulted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = game.run_level_tick(lp, nether, |g, lp| {
                        let boat = spawn_level_tick_boat(g, lp);
                        assert!(g.teleport_to_level(
                            lp,
                            Target::Boat(boat),
                            Dim::Overworld,
                            [1.5, 70.0, 1.5],
                            None,
                        ));
                        set_next_transit_publish_hook(|_, _| panic!("level tick drain"));
                        g.drain_transfers_at_level_tick(lp);
                    });
                }));
                assert_eq!(
                    panic_text(&*faulted.expect_err("the drain panicked")),
                    "level tick drain"
                );
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                assert_eq!(game.server.levels.0.depth(), 0);
                assert_eq!(game.server.levels.0.level_tick_depth(), None);
                assert!(!game.server.levels.0.is_draining_transfers());
                game.drain_transfers(lp);
                assert!(!game.server.levels.0.is_draining_transfers());
            });
            game.server.levels.0.assert_at_rest().unwrap();

            let turn = game.take_turn().unwrap();
            game.server.levels.0.level_tick_depth = Some(0);
            game.server.levels.0.set_draining_transfers(true);
            let report = game.release_turn(turn);
            assert!(report.orphan.is_none());
            assert!(matches!(
                report.into_result(),
                Err(RestFault::Registry(
                    "a turn ended with an active level tick scope"
                ))
            ));
            assert_eq!(game.server.levels.0.level_tick_depth(), None);
            assert!(!game.server.levels.0.is_draining_transfers());
            game.server.levels.0.assert_at_rest().unwrap();
        });
    }
}
