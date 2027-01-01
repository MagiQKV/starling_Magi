use crate::game::creatures::NativeSound;
use crate::game::transactions::{BodyGuard, WindowGuard};
use mod_api::{BlockPos, PlayerRef};
use sunrise_core::ticks::TickPriority;
use sunrise_sim::lan::server_effects::ServerQueuedParticle;
use sunrise_world::{fluid::FluidKind, level::states::BlockId, registry::BlockStateId};

/// What an event reads of its source player, owned at capture.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct SourceFacts {
    pub entity_id: i32,
    pub uuid: [i32; 4],
    pub at: [f64; 3],
    pub dead: bool,
}

/// The exact player behind a deferred `GameEvent`: its record, the body it had at the call and the facts read then.
#[derive(Clone, Copy, Debug)]
pub struct DeferredGameEventPlayer {
    pub key: sunrise_sim::lan::PlayerKey,
    pub body: BodyGuard,
    pub facts: SourceFacts,
}

pub enum PendingWrite {
    BlockTick(super::Dim, BlockPos, BlockId, i32, TickPriority),
    FluidTick(super::Dim, BlockPos, FluidKind, i32, TickPriority),
    /// A level or entity-bound sound. `seed` is the caller's (`ServerLevel.playSeededSound`), or
    /// `None` to draw the level's next sound seed when the sound is published (`Level.playSound`).
    Sound {
        sound: NativeSound,
        seed: Option<i64>,
    },
    Particles(ServerQueuedParticle),
    Event {
        level: super::Dim,
        id: i32,
        pos: [i32; 3],
        data: i32,
    },
    GlobalEvent {
        level: super::Dim,
        id: i32,
        pos: [i32; 3],
        data: i32,
    },
    /// `ServerLevel.blockEvent`: queued on the target level's block events at publication.
    BlockEvent {
        level: super::Dim,
        event: sunrise_world::level::pistons::BlockEventData,
    },
    /// `Block.pushEntitiesUp(old, new, level, pos)`: at publication, lifts what stands in the
    /// part `new` adds over `old` onto it, whatever the cell holds by then.
    PushEntitiesUp {
        level: super::Dim,
        pos: [i32; 3],
        old: BlockStateId,
        new: BlockStateId,
    },
    /// `Level.gameEvent` with the source's facts and hook cause frozen at the call, posted entered in `level`.
    GameEvent {
        level: super::Dim,
        event: &'static str,
        at: [f64; 3],
        context: sunrise_level::sculk::Context,
        /// The entity id the vanilla game event hook hears as cause, fixed at the call.
        cause: Option<u32>,
        /// The exact player behind a `Player` source: its lock and facts as captured, resolved by that lock at publication.
        player: Option<DeferredGameEventPlayer>,
    },
    EntityEvent {
        level: super::Dim,
        entity_id: i32,
        event: i8,
        at: [f64; 3],
    },
    PlayerSound {
        level: super::Dim,
        player: PlayerRef,
        body: BodyGuard,
        window: Option<WindowGuard>,
        sound: String,
        at: [f64; 3],
        source: usize,
        volume: f32,
        pitch: f32,
    },
    PlayerStopSound {
        level: super::Dim,
        player: PlayerRef,
        body: BodyGuard,
        window: Option<WindowGuard>,
        sound: Option<String>,
        source: Option<usize>,
    },
}
