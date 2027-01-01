//! The play state of a hosted world (PlayerList, ServerGamePacketListenerImpl,
//! ChunkMap, PlayerChunkSender): admits the players the connection threads
//! hand over, sends them the level (chunks, time, weather, entities, player
//! list), keeps their views up to date as blocks and entities change, and
//! turns what they send into events for the gameplay code. It runs on the
//! game thread inside the tick, only when the world is open to the network.
use super::{
    ActorIdentity, BodyPartsRef, GuestRead, Lan, ModePartsRef, NetEvent, PlayerBodies,
    PlayerPartsRef, PlayerProgress, PlayerRecords, PlayerSlab, ProgressParts, ProgressPartsRef,
    abilities::PlayerAbilities,
    bodies::{BodyPose, BodyResolution},
    chunk_watch::{ChunkWatchKind, ChunkWatchLog},
    chunks::ChunkEncoder,
    data::SyncData,
    entity::{
        DirtyBatch, RidingLookup, RidingWire, RowDirt, RowKey, RowSyncHint, TrackFacts,
        TrackIdentity, TrackPhase, TrackProbe, TrackSource,
    },
    guest::{Guest, InboxItem, SentEffect, resident_stack},
    player_parts::NO_RECORD,
    player_record::PlayerBody,
    track::{LevelAtRest, PairingInputs, TrackKey, TrackOrder, TrackOutput},
    weather,
};
use crate::{
    chunk::Chunk,
    collisions::SceneCollisions,
    effects::{EffectInstance, PlayerEffects},
    items::ItemStack,
    store::entity_store::{StoreTrackIo, SyncBits},
    text::Text,
    ticket_levels::Occupant,
    world::World,
};
use std::sync::{Arc, Mutex, atomic::Ordering};
use sunrise_core::game_mode::GameMode;
use sunrise_core::mth::wrap_degrees_f32 as wrap_degrees;
use sunrise_core::random::LegacyRandom;
use sunrise_protocol::ids::play::clientbound as ids;
use sunrise_protocol::{
    entity_data::{Particle, ParticleData, Particles, Value, serializer},
    packets::play::{self, Clientbound as C, Serverbound as S},
    text::{literal, translatable},
};
use {
    sunrise_core::nbt::{JavaString, Tag},
    sunrise_mod_runtime::attachments::Holder,
    sunrise_world::{
        block_collision::BlockCollisionRegistry, native_load_context::LoopContext,
        world_movement::in_range_of_ground,
    },
};

/// GameEvent types (ClientboundGameEventPacket).
pub mod advancements;
pub(in crate::lan) mod block_changes;
mod carried_check;
pub mod chat;
pub mod clock_sync;
mod fake_kicks;
mod item_particles;
mod joined;
pub mod levels;
mod move_collision;
mod moves;
pub mod passage_cross;
mod pending_move;
mod raw_inbox;
pub mod registration;
mod selector_sync;
mod spawn_info;
mod tracking;
mod tracking_pass;
use advancements::AdvancementOwners;
use chat::yellow_names;
pub use levels::HubLevelId;
pub use pending_move::{Accepted, CommittedMove, Hearing, PendingMove};
use raw_inbox::{PacketDrain, yield_raw};

pub(in crate::lan) const UNREGISTERED: &str = "guest dimension must name a registered hub level";
pub mod game_event {
    pub const NO_RESPAWN_BLOCK_AVAILABLE: u8 = 0;
    pub const START_RAINING: u8 = 1;
    pub const STOP_RAINING: u8 = 2;
    pub const CHANGE_GAME_MODE: u8 = 3;
    pub const PLAY_ARROW_HIT_SOUND: u8 = 6;
    pub const RAIN_LEVEL: u8 = 7;
    pub const THUNDER_LEVEL: u8 = 8;
    pub const GUARDIAN_ELDER_EFFECT: u8 = 10;
    pub const IMMEDIATE_RESPAWN: u8 = 11;
    pub const LIMITED_CRAFTING: u8 = 12;
    pub const LEVEL_CHUNKS_LOAD_START: u8 = 13;
}

fn initial_recipe_book_packets(sync: &SyncData, book: &crate::recipe_book::Settings) -> [C; 2] {
    let settings = (0..4)
        .flat_map(|b| [u8::from(book.open[b]), u8::from(book.filtering[b])])
        .collect();
    [
        raw(ids::RECIPE_BOOK_SETTINGS, settings),
        raw(
            ids::RECIPE_BOOK_ADD,
            sync.advancements.initial_recipe_book(book, sync),
        ),
    ]
}

// exhaustive: engine-owned configuration, constructed by the game and its network fixtures;
// not a mod API value.
#[derive(Clone, Debug)]
pub struct HubConfig {
    pub default_game_mode: i32,
    pub guest_commands: bool,
    pub force_game_mode: bool,
    pub hardcore: bool,
    pub view_distance: i32,
    pub simulation_distance: i32,
    /// `MinecraftServer.allowFlight`: true except on a dedicated server whose
    /// `allow-flight` is off.
    pub allow_flight: bool,
    pub seed: i64,
    pub max_players: usize,
    /// An integrated server: the owner's level from `ops`, the others' from Allow Commands
    /// and the guests' command access, and the integrated-only commands. Otherwise a
    /// dedicated server: operators from `ops`, the dedicated-only commands.
    pub integrated: bool,
    /// The shapes of the world's levels (their dimension types).
    pub levels: crate::chunk::LevelShapes,
    /// The own seeds of the runtime levels a mod opened with one, by id; the world's seed for
    /// the others. Kept here, not in `levels`, whose tables are leaked.
    pub level_seeds: std::collections::BTreeMap<String, i64>, // LOOKUP
}

/// `ChunkMap.setServerViewDistance`: bounds for chunk loading and tracking, not the advertised radius.
pub fn effective_view_distance(advertised: i32) -> i32 {
    advertised.clamp(2, 32)
}

/// `IntegratedServer.getProfilePermissions` / `getCustomPermissionLevel` and
/// `MinecraftServer.getProfilePermissions`.
pub fn integrated_profile_permission(
    owner: Option<(&str, u128)>,
    allow_commands: bool,
    guest_commands: bool,
    ops: &crate::fast_hash::FxHashMap<u128, u8>, // LOOKUP
    uuid: u128,
    name: &str,
) -> u8 {
    let is_owner = owner.is_some_and(|(owner_name, _)| owner_name.eq_ignore_ascii_case(name));
    // IntegratedServer.getCustomPermissionLevel: for non-owners this takes
    // precedence over any entry, even when guest command access is off.
    if !is_owner && allow_commands {
        return if guest_commands { 2 } else { 0 };
    }
    // No persisted op list on integrated servers. The hub also stores
    // temporary LAN operator levels; its automatic 0 for the owner means
    // commands are off, not that the owner's profile is listed as an op.
    let op_level = ops
        .get(&uuid)
        .copied()
        .filter(|&level| owner.is_none_or(|(_, owner_uuid)| uuid != owner_uuid) || level != 0);
    // IntegratedServer.getProfilePermissions overrides an owner's level
    // when PlayerList.isOp is true, either by entry or by Allow Commands.
    if is_owner && (op_level.is_some() || allow_commands) {
        return 4;
    }
    // MinecraftServer.getProfilePermissions: the op entry's level, or
    // ALL. The implicit-op case is already handled by the owner override.
    op_level.unwrap_or(0)
}

/// What the other players see of a player's body besides sneaking and
/// sprinting: the pose and the rest of `Entity.DATA_SHARED_FLAGS_ID`.
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyFlags {
    /// `Entity.isFallFlying`: gliding with elytra.
    pub gliding: bool,
    /// `Entity.isSwimming` (the swimming flag).
    pub swimming: bool,
    /// `Entity.getPose`: the pose the body's last `updatePlayerPose` took; none before the
    /// body exists.
    pub pose: Option<crate::pose::Pose>,
    /// `Abilities.flying`.
    pub flying: bool,
    /// `LivingEntity.isAutoSpinAttack`: Riptide's spin.
    pub spin_attack: bool,
    /// `Entity.isOnFire`.
    pub on_fire: bool,
    /// `Entity.isInvisible`: the invisibility effect.
    pub invisible: bool,
    /// The glowing effect.
    pub glowing: bool,
}

/// Everything the hub needs from the game for one tick.
pub struct TickCtx<'a> {
    /// The level this tick is for: its row, players and packets.
    pub level: HubLevelId,
    /// The active level's generator sea level (`CommonPlayerSpawnInfo`).
    pub sea_level: i32,
    pub world: &'a mut World,
    /// The server's game time this tick.
    pub game_time: i64,
    pub next_entity: &'a mut u32,
    /// Where new players appear.
    pub spawn: [f64; 3],
    /// Rotation of the world spawn sent by PlayerList.sendLevelInfo.
    pub spawn_angle: [f32; 2],
    /// The world spawn's level (`RespawnData.dimension`).
    pub spawn_dimension: &'static str,
    pub difficulty: i32,
    pub difficulty_locked: bool,
    /// The overworld clock's speed (0 when the day does not advance).
    pub clock_rate: f32,
    /// TickRateManager: the tick rate and whether the game is frozen.
    pub tick_rate: f32,
    pub tick_frozen: bool,
    /// The last step command's broadcast and the remaining ticks for joins.
    pub tick_steps: crate::clock::StepState,
    /// Block collisions, for ServerGamePacketListenerImpl's moved-wrongly
    /// check (none: moves are not checked against blocks).
    pub collision: Option<&'a BlockCollisionRegistry<'a>>,
    /// The level's world border (PlayerList.sendLevelInfo sends it).
    pub border: &'a crate::worldborder::WorldBorder,
    /// The level's columns still being generated: a column is sent once
    /// its 3×3 is at FULL (`streaming::full_around`). None: every column
    /// there is is loaded.
    pub streaming: Option<&'a sunrise_level::chunk_streamer::ChunkState>,
    /// The level's ticket levels, for the third part of a chunk's readiness to send (ticking). None:
    /// every column counts as ticking.
    pub ticking: Option<crate::ticket_levels::Levels>,
}

/// The gameplay world's entity rows of a store-backed K9 call, over the `split_for_k9_pass` I/O the hub's player rows share.
pub trait WorldTrackSource<'s>: TrackSource {
    fn store_io(&mut self) -> &mut StoreTrackIo<'s>;
    fn store_read(&self) -> &StoreTrackIo<'s>;
    /// Replaces `out` with entity `k`'s live non-empty equipment slots in wire slot order (`pairing_live` leaves equipment to this).
    fn equipment_live(&self, k: RowKey, out: &mut Vec<(u8, Option<ItemStack>)>);
    /// `DistanceManager.inEntityTickingRange` of chunk (`chunk_x`, `chunk_z`) in this level's ticket levels.
    fn in_entity_ticking_range(&self, chunk_x: i32, chunk_z: i32) -> bool;
}

/// A store-backed level's tracker split for one K9 call (`EntityStore::split_for_k9_pass`), with the world adapter over its I/O.
pub struct StorePass<'p, 's> {
    pub order: &'p mut TrackOrder<PlayerBody>,
    pub stream: &'p mut Vec<TrackOutput>,
    pub rest: &'p LevelAtRest,
    pub world: &'p mut dyn WorldTrackSource<'s>,
}

enum HubWorld<'a, 's> {
    Store(&'a mut dyn WorldTrackSource<'s>),
    Standalone(&'a mut dyn TrackSource),
}

impl<'s> HubWorld<'_, 's> {
    fn reborrow(&mut self) -> HubWorld<'_, 's> {
        match self {
            Self::Store(world) => HubWorld::Store(&mut **world),
            Self::Standalone(world) => HubWorld::Standalone(&mut **world),
        }
    }
}

/// The world of a guest-only standalone pass: no entity rows, the hub's `riding` table.
struct NoWorld<'r>(&'r super::entity::Riding);

fn no_world_row(k: RowKey) -> ! {
    unreachable!("a guest-only K9 pass has no entity row {}", k.id())
}

impl TrackSource for NoWorld<'_> {
    fn admitted_key(&self, k: RowKey) -> Option<crate::store::key::EntityKey> {
        no_world_row(k)
    }
    fn identity(&self, k: RowKey) -> TrackIdentity<'_> {
        no_world_row(k)
    }
    fn facts(&self, k: RowKey) -> TrackFacts {
        no_world_row(k)
    }
    fn before_sync(&mut self, k: RowKey) -> RowDirt {
        no_world_row(k)
    }
    fn non_default(&self, k: RowKey, _out: &mut Vec<super::track::DataEntry>) {
        no_world_row(k)
    }
    fn pairing_live(&self, k: RowKey, _out: &mut PairingInputs) {
        no_world_row(k)
    }
    fn drain_dirty(&mut self, k: RowKey, _dirt: RowDirt) -> DirtyBatch {
        no_world_row(k)
    }
    fn take_cart_steps(&mut self, k: RowKey, _out: &mut Vec<play::MinecartStep>) {
        no_world_row(k)
    }
    fn ack_sync(&mut self, k: RowKey, _bits: SyncBits) {
        no_world_row(k)
    }
    fn frame_map(&mut self, k: RowKey, _out: &mut Vec<super::entity::FrameMapPacket>) {
        no_world_row(k)
    }
    fn riding(&self) -> &dyn RidingLookup {
        self.0
    }
}

/// One placed guest's player row in a K9 call, and what its drain and ack owe the record once the call's borrows end.
#[derive(Clone, Copy)]
struct GuestTrack {
    guest: usize,
    id: u32,
    body: PlayerBody,
    uuid: u128,
    hidden: Option<u8>,
    attributes_ready: bool,
    drained: bool,
    /// The base and header dirty latches the call's one pack consumed.
    consumed_base: u8,
    consumed_header: u64,
    attributes_drained: bool,
    acked: SyncBits,
}

/// `PlayerSkinModelCustomization`'s data slot (16), as its bit in the synced header past the base slots.
const MODEL_CUSTOMISATION_HEADER_BIT: u64 =
    1 << (16 - crate::store::synced::receive::BASE_SLOT_COUNT);

/// The hub's item stack encoder split off `Hub`, so a K9 call encodes live equipment beside its tracker borrows.
#[derive(Clone, Copy)]
struct StackEncoder<'a> {
    sync: &'a SyncData,
    ids: &'a crate::fast_hash::FxHashMap<Arc<str>, i32>, // LOOKUP
    items: &'a crate::items::Items,
}

impl StackEncoder<'_> {
    fn item_id(&self, name: &str) -> i32 {
        match self.ids.get(name) {
            Some(&id) => id,
            None => (self.sync.builtin.get("minecraft:item"))
                .and_then(|items| items.id(name))
                .unwrap_or(0),
        }
    }

    fn encode(
        &self,
        source: &ItemStack,
        projected: &dyn Fn(&sunrise_world::component_value::consume_effects::Admitted),
    ) -> sunrise_protocol::item::Stack {
        resident_stack(
            source,
            &|name| self.item_id(name),
            self.sync,
            self.items,
            projected,
        )
    }
}

/// The one `TrackSource` a hub K9 call runs: entity rows from the world, player rows from the placed guests' records.
pub(in crate::lan) struct HubSource<'a, 's, P: ?Sized> {
    world: HubWorld<'a, 's>,
    players: &'a P,
    guests: &'a mut [GuestTrack],
    riders: &'a [(PlayerBody, i32)],
    stacks: StackEncoder<'a>,
}

impl<'a, P: PlayerBodies + ?Sized> HubSource<'a, '_, P> {
    fn world(&self) -> &dyn TrackSource {
        match &self.world {
            HubWorld::Store(world) => &**world,
            HubWorld::Standalone(world) => &**world,
        }
    }

    fn world_mut(&mut self) -> &mut dyn TrackSource {
        match &mut self.world {
            HubWorld::Store(world) => &mut **world,
            HubWorld::Standalone(world) => &mut **world,
        }
    }

    fn guest_at(&self, k: RowKey) -> usize {
        let TrackKey::Player(track) = k else {
            unreachable!("entity row {} is the world's", k.id())
        };
        (self.guests.iter())
            .position(|g| g.id == track.id && g.body == track.body)
            .expect("a K9 player row names a placed guest of this call")
    }

    /// The guest's body view, and its live entity when the row's body guard is still current.
    fn guest_body(
        &self,
        at: usize,
    ) -> (
        BodyPartsRef<'a>,
        Option<&'a super::player_body::PlayerEntity>,
    ) {
        let players: &'a P = self.players;
        let body = self.guests[at].body;
        let view = players.body_view(body.key).expect(NO_RECORD);
        let entity = (view.body.current_guard() == Some(body.guard))
            .then(|| view.body.state().entity())
            .flatten();
        (view, entity)
    }

    fn fill_seats(&self, id: i32, out: &mut PairingInputs) {
        RidingLookup::passengers(self, id, &mut out.passengers);
        out.vehicle = self.vehicle_of(id).map(|vehicle| {
            let mut seats = Default::default();
            RidingLookup::passengers(self, vehicle, &mut seats);
            (vehicle, seats)
        });
    }
}

impl<P: PlayerBodies + ?Sized> RidingLookup for HubSource<'_, '_, P> {
    fn passengers(&self, vehicle: i32, out: &mut smallvec::SmallVec<[i32; 4]>) {
        match &self.world {
            HubWorld::Store(world) => RidingLookup::passengers(
                &RidingWire::new(world.store_read(), self.riders),
                vehicle,
                out,
            ),
            HubWorld::Standalone(world) => world.riding().passengers(vehicle, out),
        }
    }

    fn vehicle_of(&self, passenger: i32) -> Option<i32> {
        match &self.world {
            HubWorld::Store(world) => {
                RidingWire::new(world.store_read(), self.riders).vehicle_of(passenger)
            }
            HubWorld::Standalone(world) => world.riding().vehicle_of(passenger),
        }
    }

    fn carries(&self, vehicle: i32, known: Option<crate::store::key::EntityKey>) -> bool {
        match &self.world {
            HubWorld::Store(world) => {
                RidingWire::new(world.store_read(), self.riders).carries(vehicle, known)
            }
            HubWorld::Standalone(world) => world.riding().carries(vehicle, known),
        }
    }

    fn rides(&self, passenger: i32, known: Option<crate::store::key::EntityKey>) -> bool {
        match &self.world {
            HubWorld::Store(world) => {
                RidingWire::new(world.store_read(), self.riders).rides(passenger, known)
            }
            HubWorld::Standalone(world) => world.riding().rides(passenger, known),
        }
    }
}

impl<P: PlayerBodies + ?Sized> TrackSource for HubSource<'_, '_, P> {
    fn admitted_key(&self, k: RowKey) -> Option<crate::store::key::EntityKey> {
        match k {
            TrackKey::Entity(_) => self.world().admitted_key(k),
            TrackKey::Player(_) => None,
        }
    }

    fn identity(&self, k: RowKey) -> TrackIdentity<'_> {
        match k {
            TrackKey::Entity(_) => self.world().identity(k),
            TrackKey::Player(_) => TrackIdentity {
                uuid: self.guests[self.guest_at(k)].uuid,
                custom_kind: None,
                general: None,
            },
        }
    }

    fn facts(&self, k: RowKey) -> TrackFacts {
        if let TrackKey::Entity(_) = k {
            return self.world().facts(k);
        }
        let at = self.guest_at(k);
        let g = self.guests[at];
        let (view, entity) = self.guest_body(at);
        let mode = self.players.mode_view(g.body.key).expect(NO_RECORD);
        let motion = entity.map(|e| &e.motion);
        let mut sync = motion.map_or(SyncBits::EMPTY, |m| m.sync_bits());
        sync.remove(g.acked);
        let position = view.body.position();
        let in_ticking_range = match &self.world {
            HubWorld::Store(world) => world.in_entity_ticking_range(
                (position[0].floor() as i32) >> 4,
                (position[2].floor() as i32) >> 4,
            ),
            // A standalone level has no ticket levels: every column ticks (`TickCtx::ticking` None).
            HubWorld::Standalone(_) => true,
        };
        TrackFacts {
            id: g.id as i32,
            kind: mod_api::__private::entity_types::PLAYER,
            position,
            entity_position: position,
            velocity: motion.map_or([0.0; 3], |m| [m.velocity.x, m.velocity.y, m.velocity.z]),
            yaw: view.yaw,
            pitch: view.pitch,
            head_yaw: view.presence.head_yaw,
            data: 0,
            on_ground: view.body.on_ground(),
            vertical_collision: false,
            horizontal_collision: false,
            precise: false,
            stepped: false,
            improved_cart: false,
            fall_flying: motion.is_some_and(|m| m.fall_flying),
            acceleration: None,
            leash: None,
            sync,
            in_ticking_range,
            spectator: mode.spectator(),
            watching: view.presence.watching,
            hidden: g.hidden,
            sync_hint: RowSyncHint::UNKNOWN,
        }
    }

    fn current_facts(
        &self,
        k: RowKey,
        admitted: Option<crate::store::key::EntityKey>,
    ) -> Option<TrackFacts> {
        match k {
            TrackKey::Entity(_) => self.world().current_facts(k, admitted),
            TrackKey::Player(_) => admitted.is_none().then(|| self.facts(k)),
        }
    }

    fn current_probe(
        &self,
        k: RowKey,
        admitted: Option<crate::store::key::EntityKey>,
    ) -> Option<TrackProbe> {
        match k {
            TrackKey::Entity(_) => self.world().current_probe(k, admitted),
            TrackKey::Player(_) => admitted.is_none().then(|| self.facts(k).probe()),
        }
    }

    fn before_sync(&mut self, k: RowKey) -> RowDirt {
        // Players: `run_k9_level_tracking` projects effects first (`sync_level_guest_live_metadata`) and nothing writes during the pass.
        if let TrackKey::Entity(_) = k {
            return self.world_mut().before_sync(k);
        }
        let at = self.guest_at(k);
        let g = self.guests[at];
        if g.drained {
            return RowDirt::default();
        }
        let entity = self.guest_body(at).1;
        RowDirt {
            data: entity.is_some_and(crate::lan::track::player_entity_has_dirty_data),
            attributes: g.attributes_ready
                && entity.is_some_and(|e| !e.motion.attributes.sync().is_empty()),
        }
    }

    fn before_sync_with_facts(&mut self, k: RowKey, f: &TrackFacts) -> RowDirt {
        match k {
            TrackKey::Entity(_) => self.world_mut().before_sync_with_facts(k, f),
            TrackKey::Player(_) => self.before_sync(k),
        }
    }

    fn non_default(&self, k: RowKey, out: &mut Vec<super::track::DataEntry>) {
        if let TrackKey::Entity(_) = k {
            return self.world().non_default(k, out);
        }
        out.clear();
        if let Some(entity) = self.guest_body(self.guest_at(k)).1 {
            crate::lan::track::pack_player_entity_non_default(entity, out);
        }
    }

    fn pairing_live(&self, k: RowKey, out: &mut PairingInputs) {
        let id = match k {
            TrackKey::Entity(_) => {
                self.world().pairing_live(k, out);
                if let HubWorld::Store(world) = &self.world {
                    let mut stacks = Vec::new();
                    world.equipment_live(k, &mut stacks);
                    out.equipment.clear();
                    out.equipment.extend(stacks.iter().map(|(slot, stack)| {
                        (
                            *slot,
                            stack.as_ref().map(|s| self.stacks.encode(s, &|_| ())),
                        )
                    }));
                }
                self.world().facts(k).id
            }
            TrackKey::Player(track) => {
                let at = self.guest_at(k);
                out.add.data = 0;
                out.attributes.clear();
                if let Some(entity) = self.guest_body(at).1 {
                    (out.attributes).extend(super::attributes::syncable_snapshots(
                        &entity.motion.attributes,
                    ));
                }
                out.equipment.clear();
                let record = self.players.view(track.body.key).expect(NO_RECORD);
                for index in 0..EQUIPMENT_WIRE_SLOTS {
                    if let Some(stack) = equipment_source(record, index) {
                        out.equipment
                            .push((index as u8, Some(self.stacks.encode(stack, &|_| ()))));
                    }
                }
                out.leash_holder = None;
                track.id as i32
            }
        };
        self.fill_seats(id, out);
    }

    fn drain_dirty(&mut self, k: RowKey, dirt: RowDirt) -> DirtyBatch {
        if let TrackKey::Entity(_) = k {
            return self.world_mut().drain_dirty(k, dirt);
        }
        let at = self.guest_at(k);
        let mut batch = DirtyBatch::default();
        if self.guests[at].drained {
            return batch;
        }
        let (mut consumed_base, mut consumed_header) = (0, 0);
        if let Some(entity) = self.guest_body(at).1 {
            if crate::lan::track::player_entity_has_dirty_data(entity) {
                crate::lan::track::pack_player_entity_dirty(entity, &mut batch.data);
                consumed_base = entity.synced_base().dirty;
                consumed_header = entity.synced_slots().header.dirty;
            }
            let attributes = &entity.motion.attributes;
            if self.guests[at].attributes_ready && !attributes.sync().is_empty() {
                for handle in attributes.sync().values().flatten() {
                    if let (Ok(key), Ok(instance)) =
                        (attributes.attribute(handle), attributes.instance(handle))
                    {
                        (batch.attributes)
                            .push(super::attributes::snapshot(key.attribute(), instance));
                    }
                }
            }
        }
        let g = &mut self.guests[at];
        g.drained = true;
        g.consumed_base = consumed_base;
        g.consumed_header = consumed_header;
        g.attributes_drained = !batch.attributes.is_empty();
        batch
    }

    fn take_cart_steps(&mut self, k: RowKey, out: &mut Vec<play::MinecartStep>) {
        if let TrackKey::Entity(_) = k {
            self.world_mut().take_cart_steps(k, out);
        }
    }

    fn ack_sync(&mut self, k: RowKey, bits: SyncBits) {
        match k {
            TrackKey::Entity(_) => self.world_mut().ack_sync(k, bits),
            TrackKey::Player(_) => {
                let at = self.guest_at(k);
                self.guests[at].acked |= bits;
            }
        }
    }

    fn frame_map(&mut self, k: RowKey, out: &mut Vec<super::entity::FrameMapPacket>) {
        match k {
            TrackKey::Entity(_) => self.world_mut().frame_map(k, out),
            TrackKey::Player(_) => unreachable!("player row {} is no item frame", k.id()),
        }
    }

    fn riding(&self) -> &dyn RidingLookup {
        self
    }
}

/// Destination placement and viewed-level handoff after the command-tree send.
pub struct LevelChange {
    /// A direct teleport keeps its prior velocity instead of sending a stop.
    pub keep_motion: bool,
    at: [f64; 3],
    yaw: f32,
    pitch: Option<f32>,
    view: Option<sunrise_protocol::viewed_levels::Level>,
}

/// What the gameplay code has to do for a guest.
pub enum HostEvent {
    /// Release input reservations only after this segment has finished in Game.
    InputCredits(Vec<super::guest::InputCredit>),
    RawPayload(Box<crate::raw_payloads::Delivery>),
    /// A joined player's play pong; dispatch before resuming their inbox.
    PlayerPong {
        conn: u32,
        id: i32,
    },
    /// A guest entered the world; load their saved state.
    Joined(u32, Option<super::configuration_tasks::Configured>),
    /// A guest left (state to save, entities to drop).
    Left(Box<Guest>),
    /// Slot synchronization found a container whose backing storage is gone.
    CloseInvalidContainer {
        conn: u32,
        window: i32,
        generation: u64,
    },
    Packet(u32, Box<S>),
    /// A guest sent new client information: the values before and after, for the mods.
    ClientInformation(
        u32,
        Box<sunrise_protocol::packets::configuration::ClientInformation>,
        Box<sunrise_protocol::packets::configuration::ClientInformation>,
    ),
    /// A changed movement report is held for the game to rule on ([`Hub::resolve_move`]).
    PlayerMove(u32),
    /// An accepted report whose effects the game completes before the inbox resumes.
    AcceptedMove(u32, CommittedMove),
    /// A guest's client finished loading the level around them.
    PlayerLoaded(u32),
    /// A guest changed recipe book settings.
    RecipeBookSettings {
        conn: u32,
        book: i32,
        open: bool,
        filtering: bool,
    },
    /// A guest changed sneaking in a player input packet, already applied.
    Sneak {
        conn: u32,
        sneaking: bool,
    },
    /// A loaded guest sent their current player input flags.
    Input {
        conn: u32,
        flags: i32,
    },
    /// A guest was kicked, with the reason rendered by the hub.
    Kicked {
        conn: u32,
        player: u128,
        name: String,
        reason: String,
    },
    /// A guest's client started (`flying`) or stopped flying (their abilities packet), applied to
    /// the guest already: the game tells the mods, which may refuse it.
    Flight {
        conn: u32,
        flying: bool,
    },
    /// A chat message the sender's chain let through. The game fires
    /// `ServerChatEvent` when subscribed, then owns its publication.
    ChatSubmitted {
        message: Box<chat::ChatMessage>,
        bound: Box<play::ChatTypeBound>,
        name: String,
    },
    /// A new chat session's announcement (`PlayerInfoUpdate` with
    /// INITIALIZE_CHAT) held behind a `ChatSubmitted` of the same tick: the
    /// game broadcasts it once it has relayed that message.
    ChatSessionStarted(Box<play::PlayerInfoUpdate>),
    /// A server log warning (ServerGamePacketListenerImpl's LOGGER.warn).
    Warn(String),
    /// A server log error (LOGGER.error).
    Error(String),
}

/// The criteria `CriteriaTriggers.TICK` granted one player.
pub struct TickGrants {
    pub player: u128,
    pub entity_id: i32,
    pub name: String,
    pub conn: u32,
    pub now_millis: i64,
    pub first_tick: bool,
    pub sync: Arc<SyncData>,
    pub grants: Vec<super::advancements::CriterionGrant>,
}

/// What one player started and stopped tracking, in order, for the game to tell the mods.
pub struct TrackingBatch {
    pub player: u128,
    pub name: String,
    pub conn: u32,
    pub events: Vec<super::entity::TrackEvent>,
    /// The output of the pass that made `events`, not sent yet: the game sends it up to each
    /// event's packet (`TrackEvent::at`) before telling the mods (`Hub::send_tracking_out`).
    /// Empty when it went out with the pass (no mod listened); `at` is then None.
    pub held: Vec<super::Body>,
}

/// A holder whose synced attachments one player is sent whole, because the
/// player started seeing it.
pub struct AttachmentSnapshot {
    pub player: u128,
    pub holder: Holder,
    /// For an entity pairing already written, the holder and watermark its bundle covered.
    pub paired_sync_from: Option<(Holder, u64)>,
}

/// Queues `holders` as snapshots for `player`.
fn queue_snapshots(
    snapshots: &mut Vec<AttachmentSnapshot>,
    player: u128,
    holders: impl IntoIterator<Item = Holder>,
) {
    snapshots.extend(holders.into_iter().map(|holder| AttachmentSnapshot {
        player,
        holder,
        paired_sync_from: None,
    }));
}

/// Moves a guest's tracking events into `out`, one batch, and the entities it
/// started tracking into `snapshots`. `held` is the output of the pass that made
/// them, kept back for the game; without it the output is already sent and the
/// events lose their place in it.
fn take_tracking(
    g: &mut Guest,
    out: &mut Vec<TrackingBatch>,
    snapshots: &mut Vec<AttachmentSnapshot>,
    sync_attachments: bool,
    held: Option<Vec<super::Body>>,
) {
    let mut events = g.tracker.take_events();
    if held.is_none() {
        for e in &mut events {
            e.at = None;
        }
    }
    if !events.is_empty() {
        if sync_attachments {
            snapshots.extend(events.iter().filter(|event| event.start).map(|event| {
                AttachmentSnapshot {
                    player: g.uuid,
                    holder: Holder::Entity(event.entity as u32),
                    paired_sync_from: event.attachment_sync_from,
                }
            }));
        }
        out.push(TrackingBatch {
            player: g.uuid,
            name: g.name.clone(),
            conn: g.conn,
            events,
            held: held.unwrap_or_default(),
        });
    }
}

pub struct Hub {
    packet_drain: Option<PacketDrain>,
    /// Main-thread world identity used to bind typed network-context player handles.
    pub payload_player_epoch: Option<mod_api::WorldEpoch>,
    /// Clicks on and closings of native mods' menus, for the game.
    pub native_menu_events: Vec<super::menu::NativeMenuEvent>,
    /// The chunks players started and stopped watching, for the mods
    /// (`chunk_watch`): recorded only while a mod listens.
    pub chunk_watches: ChunkWatchLog,
    /// Kicks waiting for the game thread to notify native mods.
    pending_kicks: Vec<HostEvent>,
    /// The player who left whose logout the mods are hearing (`player_logged_out`), by
    /// connection: listed again with the online players though no longer in a level, as one
    /// who quit from the End credits is.
    pub departing: Option<u32>,
    /// A native mod listens to `player_move`: a changed report waits for the game ([`pending_move`]).
    pub moves_listened: bool,
    section_events: Vec<pending_move::GuestSection>,
    accepted_seats: crate::fast_hash::FxHashMap<Occupant, pending_move::AcceptedSeat>, // LOOKUP
    /// This hub's game owns the movement effects that need an acting player and a live level.
    pub dispatch_move_effects: bool,
    /// `[transfer]` on (a dedicated server's `--transfers`): the players a proxy
    /// said would arrive (`player-expect`). None while it is off.
    pub transfers: Option<super::arrivals::Transfers>,
    /// The entities players started and stopped tracking, collected by
    /// `collect_tracking`, for the game to tell the mods.
    pub native_tracking: Vec<TrackingBatch>,
    /// The players' own state waits for the game to tell the mods of the pass
    /// (`finish_tracking_pass`).
    players_after_tracking: bool,
    /// Stops whose removal waits for a captured sound (`hold_sound_removals`): the game tells
    /// them once `finish_captured_sounds` has sent it, so what a mod sends follows the removal.
    pub tracking_after_sounds: Vec<TrackingBatch>,
    /// The holders players started seeing, for the game to send their synced
    /// attachments (`flush_attachment_sync`).
    pub attachment_snapshots: Vec<AttachmentSnapshot>,
    /// Whether native mods can produce synced attachments.
    pub sync_attachments: bool,
    /// Server's read-only attachment codec context for sync projection and player saves.
    pub attachment_codec_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    /// Criteria `CriteriaTriggers.TICK` granted to players, for the game to tell the mods.
    pub native_advancement_grants: Vec<TickGrants>,
    pub native_reload_pending: bool,
    /// Whether any native mod is loaded: `Input` and `Sneak` events only exist for them, so
    /// the hub queues none otherwise. The game sets it before each poll.
    pub mods_loaded: bool,
    /// Players a native mod hid (`native_hide_player`), by UUID, on or off:
    /// only players of at least that permission level see them, in the
    /// player list, the world and their joining and leaving.
    pub hidden: crate::fast_hash::FxHashMap<u128, u8>, // LOOKUP
    pub lan: Lan,
    pub config: HubConfig,
    /// What the hooks fired inside a click or a name format are given; the
    /// game replaces it on each reload.
    pub loop_context: Arc<LoopContext>,
    pub encoder: ChunkEncoder,
    pub guests: super::guest_list::GuestList,
    pub(in crate::lan) sync: Arc<SyncData>,
    default_mob_variants: Mutex<(Arc<SyncData>, DefaultMobVariants)>,
    /// The active world session rule definitions.
    pub rule_registry: Arc<crate::gamerules::RuleRegistry>,
    pub ticks: u64,
    /// `Level.soundSeedGenerator`: a fresh `nextLong` per `playSound`.
    pub(super) sound_seeds: Mutex<LegacyRandom>,
    pub(super) sound_order: Mutex<super::sound_order::SoundOrder>,
    /// The `player_movement_check` and `elytra_movement_check` game rules,
    /// set by the game before each tick.
    pub movement_checks: (bool, bool),
    /// The level's entities that can be solid to a player (boats, shulkers, happy ghasts), set by
    /// the game once before each tick's packets: the moved-wrongly check resolves a report
    /// against those meeting the move's swept box (`Entity.collide`'s entity collisions).
    pub move_solids: Vec<crate::entity_solids::Candidate>,
    /// The boxes of those meeting the move being checked: kept so a reported move allocates
    /// nothing once it has grown.
    pub(super) move_boxes: Mutex<Vec<sunrise_core::geometry::Aabb>>,
    /// The `immediate_respawn` game rule, as the players were last told.
    immediate_respawn: bool,
    /// The `reduced_debug_info` game rule, as the players were last told.
    reduced_debug_info: bool,
    /// The `limited_crafting` game rule, as the players were last told.
    pub limited_crafting: bool,
    /// An integrated server's owner (`MinecraftServer.isSingleplayerOwner`),
    /// whose moves are never checked.
    pub singleplayer_owner: Option<u128>,
    /// Whether the world allows commands (`WorldData.isAllowCommands`).
    pub allow_commands: bool,
    /// The world is superflat (`ServerLevel.isFlat`, a world-wide flag, sent as
    /// `CommonPlayerSpawnInfo.isFlat` in every dimension).
    pub flat_world: bool,
    /// The world is the Debug preset (`CommonPlayerSpawnInfo.isDebug`).
    pub debug_world: bool,
    /// Who rides what, set by the game before each tick, for `told_self` and the paths without a store.
    pub riding: super::entity::Riding,
    /// The host's own player body and entity id (`PlayerKey::CONSOLE`) a store-backed pass reads as a rider or vehicle; None without one.
    pub console_rider: Option<(super::player_record::PlayerBody, i32)>,
    /// `lastEquipmentItems` (see `living_attributes.rs`): each entity's equipment as last broadcast from its tick, by entity id.
    pub equipment_sent:
        crate::fast_hash::FxHashMap<u32, Box<[Option<sunrise_items::items::ItemStack>; 8]>>, // LOOKUP
    /// The scoreboard's teams, set by the game each tick, for players' display names.
    pub teams: Vec<crate::scoreboard::Team>,
    /// Names a server mod shows for players in chat and the Tab list
    /// (`native_set_nickname`), by UUID. Their real name stays everywhere
    /// else: the log, commands, the hover of the shown name.
    pub nicknames: std::collections::BTreeMap<u128, String>, // LOOKUP
    /// The name the server's user cache knew a joining player by, by UUID, looked up before the
    /// cache learns the new one (PlayerList.placeNewPlayer's `oldName`); taken by the join line.
    pub former_names: crate::fast_hash::FxHashMap<u128, String>, // LOOKUP
    ticking: (f32, bool),
    /// The `tick_steps` count last broadcast.
    stepping: u32,
    /// Operators and their permission levels (dedicated servers).
    pub ops: crate::fast_hash::FxHashMap<u128, u8>, // LOOKUP
    /// `entity-broadcast-range-percentage` (dedicated servers).
    pub entity_range_percent: i32,
    /// `spawn-protection` (dedicated servers): the radius around the world
    /// spawn that only operators may change.
    pub spawn_protection: i32,
    /// `chat-spam-threshold-seconds` as a TickThrottler threshold (20 a second):
    /// over it, a guest who is not an operator is kicked. 0 never kicks.
    pub chat_spam_threshold: i32,
    /// `command-spam-threshold-seconds`, as `chat_spam_threshold`.
    pub command_spam_threshold: i32,
    /// `server.toml`'s `admin_feedback_to_ops` (dedicated servers): whether
    /// the other operators get a command's `[name: ...]` line (vanilla's
    /// broadcastToAdmins). False keeps it to the console's log.
    pub admin_feedback_to_ops: bool,
    pub(in crate::lan) levels: levels::HubRows,
    // LOOKUP
    level_ids: crate::fast_hash::FxHashMap<&'static str, HubLevelId>,
    /// The published clock rows every time packet reads (I-CLK.4).
    pub(in crate::lan) clocks: clock_sync::ClockWireSnapshot,
    /// Staged clock layout metadata and optional replacement snapshots, validated and installed by `commit_row`.
    staged_clocks: Vec<(HubLevelId, registration::StagedClocks)>,
    sync_generation: u64,
    // LOOKUP
    item_ids: crate::fast_hash::FxHashMap<Arc<str>, i32>,
    // LOOKUP
    entity_types: crate::fast_hash::FxHashMap<String, i32>,
    /// Every player body with its entity id, the `RidingWire` of a store-backed pass reads, kept between ticks.
    track_riders: Vec<(super::player_record::PlayerBody, i32)>,
    /// What one tick of entity tracking sends each guest, kept between ticks.
    entity_out: Vec<Vec<super::Body>>,
    /// The placed guests' player rows of the running K9 pass, reused across ticks.
    track_guests: Vec<GuestTrack>,
    /// Reused viewer `(ConnIncarnation, ViewerCaps)` slice aligned with `tracking_viewers_and_views`.
    track_viewer_conns: Vec<(super::track::ConnIncarnation, super::track::ViewerCaps)>,
    /// Reused live id set for K9 admission/retirement reconciliation.
    track_present: crate::fast_hash::FxHashSet<u32>, // LOOKUP
    /// Reused id scratch for retiring rows absent from the level.
    track_gone: Vec<u32>,
    /// Guarded player bodies whose dirty attributes are eligible to sync on the tracker pass (#5560).
    player_attributes_ready: crate::fast_hash::FxHashSet<super::player_record::PlayerBody>, // LOOKUP
    /// Server mods' commands, a root in the commands report's format, sent
    /// after vanilla's; the key the game last set them for.
    mod_commands: (serde_json::Value, Option<u64>),
    selector_tokens: Vec<sunrise_game_data::registries::SelectorToken>,
    /// Players' areas in other levels and what their clients view of them (#3716).
    pub viewed: super::viewed_levels::ViewedLevels,
}

fn string(s: &str) -> Tag {
    Tag::String(JavaString::from(s))
}

/// A player's display name was formatted. Replace `displayname` to change it. Both sides.
#[inline(never)]
pub fn native_player_name_format(context: &LoopContext, username: &Text, displayname: &mut Text) {
    crate::native_client_hooks::player_name_format(context, username, displayname);
}

fn formatted_player_name(context: &LoopContext, name: &str, component: Tag) -> Tag {
    if !crate::native_client_hooks::has_mods() {
        return component;
    }
    let username = crate::text::Text::literal(name);
    let original = crate::scoreboard::tag_to_json(&component);
    let mut displayname = crate::scoreboard::comp_text(&original).with_component(original.clone());
    native_player_name_format(context, &username, &mut displayname);
    let result = displayname.component();
    if result == original {
        component
    } else {
        crate::scoreboard::component_tag(&result)
    }
}

/// Player.getDisplayName for a player in no team: the name, suggesting
/// `/tell NAME `, showing the player on hover and inserting the name.
pub fn display_name(context: &LoopContext, uuid: u128, name: &str) -> Tag {
    let words = [
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ];
    let component = Tag::compound([
        ("text", string(name)),
        (
            "click_event",
            Tag::compound([
                ("action", string("suggest_command")),
                ("command", string(&format!("/tell {name} "))),
            ]),
        ),
        (
            "hover_event",
            Tag::compound([
                ("action", string("show_entity")),
                ("id", string("minecraft:player")),
                ("uuid", Tag::IntArray(words.to_vec())),
                ("name", string(name)),
            ]),
        ),
        ("insertion", string(name)),
    ]);
    formatted_player_name(context, name, component)
}

/// ServerPlayer.getTabListDisplayName: the name the Tab list shows for
/// `player`, None to let the client choose it. Replace `display_name` to
/// change it.
#[inline(never)]
pub fn native_player_tab_list_name_format(
    context: &LoopContext,
    player: u128,
    name: &str,
    display_name: &mut Option<Text>,
) {
    crate::native_client_hooks::player_tab_list_name_format(context, player, name, display_name);
}

/// Cached vanilla default variant network ids for the hub's current [`SyncData`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefaultMobVariants {
    pub pig: Option<i32>,
    pub pig_sound: Option<i32>,
    pub cow: Option<i32>,
    pub cow_sound: Option<i32>,
    pub chicken: Option<i32>,
    pub chicken_sound: Option<i32>,
    pub frog: Option<i32>,
    pub zombie_nautilus: Option<i32>,
}

impl DefaultMobVariants {
    fn resolve(sync: &SyncData) -> Self {
        Self {
            pig: sync.id("minecraft:pig_variant", "minecraft:temperate"),
            pig_sound: sync.id("minecraft:pig_sound_variant", "minecraft:classic"),
            cow: sync.id("minecraft:cow_variant", "minecraft:temperate"),
            cow_sound: sync.id("minecraft:cow_sound_variant", "minecraft:classic"),
            chicken: sync.id("minecraft:chicken_variant", "minecraft:temperate"),
            chicken_sound: sync.id("minecraft:chicken_sound_variant", "minecraft:classic"),
            frog: sync.id("minecraft:frog_variant", "minecraft:temperate"),
            zombie_nautilus: sync.id("minecraft:zombie_nautilus_variant", "minecraft:temperate"),
        }
    }
}

impl Hub {
    /// Player.getDisplayName: the name formatted for the player's team
    /// (PlayerTeam.formatNameForTeam), suggesting `/tell NAME `, showing the
    /// player on hover and inserting the name.
    /// A nickname (`nicknames`) takes the name's place in the text; the
    /// hover, the suggested `/tell` and the insertion keep the real name.
    pub fn player_display_name(&self, uuid: u128, name: &str) -> Tag {
        let shown = self.nicknames.get(&uuid).map_or(name, String::as_str);
        let team = self.teams.iter().find(|t| t.players.contains(name));
        if team.is_none() && shown == name {
            return display_name(&self.loop_context, uuid, name);
        }
        let mut c = match team {
            Some(team) => team.formatted_name_comp(&crate::scoreboard::literal(shown)),
            None => serde_json::json!({ "text": shown }),
        };
        c["click_event"] =
            serde_json::json!({"action": "suggest_command", "command": format!("/tell {name} ")});
        c["hover_event"] = serde_json::json!({"action": "show_entity", "id": "minecraft:player",
            "uuid": sunrise_protocol::crypto::uuid_string(uuid), "name": name});
        c["insertion"] = name.into();
        formatted_player_name(
            &self.loop_context,
            name,
            crate::scoreboard::component_tag(&c),
        )
    }
}

impl Hub {
    /// The kept `track_riders` buffer's capacity, so tests can pin that an add point does not grow it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn track_riders_capacity(&self) -> usize {
        self.track_riders.capacity()
    }
    /// PlayerList.placeNewPlayer's join line: `multiplayer.player.joined`, or
    /// `multiplayer.player.joined.renamed` with the cached old name when the
    /// player's name changed (ignoring case) since the user cache last saw it.
    fn joined_line(&mut self, uuid: u128, name: &str) -> Tag {
        let display = self.player_display_name(uuid, name);
        match self
            .former_names
            .remove(&uuid)
            .filter(|old| !old.eq_ignore_ascii_case(name))
        {
            Some(old) => yellow_names(
                "multiplayer.player.joined.renamed",
                vec![display, string(&old)],
            ),
            None => yellow_names("multiplayer.player.joined", vec![display]),
        }
    }
}

/// An entity type's registry id, remembered once looked up; a mod's own kind names itself in `custom`.
fn entity_type(
    types: &mut crate::fast_hash::FxHashMap<String, i32>, // LOOKUP
    sync: &SyncData,
    kind: mod_api::EntityTypeKey,
    custom: Option<&str>,
) -> Option<i32> {
    let name = custom.or_else(|| crate::store::classes_generated::kind_spec(kind).map(|s| s.id))?;
    if let Some(id) = types.get(name) {
        return Some(*id);
    }
    let id = sync.builtin.get("minecraft:entity_type")?.id(name)?;
    types.insert(name.to_owned(), id);
    Some(id)
}

/// ChunkTrackingView.contains: the chunks a player at (cx, cz) with view
/// distance `r` is sent (isWithinDistance with the neighbours' buffer).
pub(super) fn tracked(cx: i32, cz: i32, r: i32, x: i32, z: i32) -> bool {
    let dx = i64::from(((x - cx).abs() - 2).max(0));
    let dz = i64::from(((z - cz).abs() - 2).max(0));
    dx * dx + dz * dz < i64::from(r) * i64::from(r)
}

/// `PlayerChunkSender.dropChunk` for a chunk leaving `g`'s view: dropped silently while still
/// pending; otherwise forgotten, sent or not (a dead player is told nothing).
fn drop_chunk(
    log: &mut ChunkWatchLog,
    g: &mut super::guest::Guest,
    body: BodyPartsRef<'_>,
    key: (i32, i32),
) {
    if g.pending_chunks.remove(&pack(key)) {
        return;
    }
    g.sent_chunks.remove(&key);
    super::chunk_watch::unwatch(log, g, key);
    if !body.death.dead {
        g.send(&C::ForgetLevelChunk(play::ForgetLevelChunk {
            pos: [key.0, key.1],
        }));
    }
}

/// `ChunkPos.pack`: x in the low and z in the high 32 bits, the pending set's key.
pub(super) fn pack((x, z): (i32, i32)) -> i64 {
    (u64::from(x as u32) | (u64::from(z as u32) << 32)) as i64
}

/// The chunk `pack` packed.
fn unpack(p: i64) -> (i32, i32) {
    (p as i32, (p >> 32) as i32)
}

/// `ChunkTrackingView.difference` from `last` (none: `EMPTY`) to `next`, as (chunk, whether
/// `next` sees it): one walk, by x then z, over the square both views' squares fit in when the
/// squares meet; else every chunk of `last` leaving, then every chunk of `next` entering.
fn view_difference(
    last: Option<((i32, i32), i32)>,
    next: ((i32, i32), i32),
) -> Vec<((i32, i32), bool)> {
    // `Positioned.minX()`..`maxX()`: the radius and a column of the neighbours' buffer.
    let square =
        |((cx, cz), r): ((i32, i32), i32)| (cx - r - 1, cz - r - 1, cx + r + 1, cz + r + 1);
    let sees = |((cx, cz), r): ((i32, i32), i32), x, z| tracked(cx, cz, r, x, z);
    let each = |view: ((i32, i32), i32), out: &mut Vec<((i32, i32), bool)>, entering: bool| {
        let (x0, z0, x1, z1) = square(view);
        for x in x0..=x1 {
            for z in z0..=z1 {
                if sees(view, x, z) {
                    out.push(((x, z), entering));
                }
            }
        }
    };
    let mut out = Vec::new();
    match last {
        Some(last) if last == next => {}
        Some(last) => {
            let ((ax0, az0, ax1, az1), (bx0, bz0, bx1, bz1)) = (square(last), square(next));
            if ax0 <= bx1 && ax1 >= bx0 && az0 <= bz1 && az1 >= bz0 {
                for x in ax0.min(bx0)..=ax1.max(bx1) {
                    for z in az0.min(bz0)..=az1.max(bz1) {
                        let (saw, sees_now) = (sees(last, x, z), sees(next, x, z));
                        if saw != sees_now {
                            out.push(((x, z), sees_now));
                        }
                    }
                }
            } else {
                each(last, &mut out, false);
                each(next, &mut out, true);
            }
        }
        None => each(next, &mut out, true),
    }
    out
}

/// `ChunkHolder.getChunkToSend` being set: the column is loaded and lit, and while the level
/// streams, its light's neighbours are there too (ChunkStatus.LIGHT needs them at
/// INITIALIZE_LIGHT).
fn ticks(ticking: Option<&crate::ticket_levels::Levels>, (x, z): (i32, i32)) -> bool {
    ticking.is_none_or(|levels| levels.loaded_ticking(x, z))
}

/// `ChunkMap.getChunkToSend` at `key`: the column is lit (`ChunkHolder`'s send dependency waits for
/// the light), its 3×3 is at FULL (`ChunkMap.prepareTickingChunk`: `streaming::full_around`), and
/// its ticket level is ticking (the holder's ticking future).
fn send_ready(
    world: &World,
    streaming: Option<&sunrise_level::chunk_streamer::ChunkState>,
    ticking: Option<&crate::ticket_levels::Levels>,
    key: (i32, i32),
) -> bool {
    readiness(world, streaming, ticking, key) == Readiness::Ready
}

/// A level as its chunk pass sees it: its name, the world, its streaming and its ticket levels,
/// which readiness is asked against (`readiness`). The level in place, or one parked.
#[derive(Clone, Copy)]
pub struct LevelNow<'a> {
    pub dimension: &'a str,
    pub world: &'a World,
    pub streaming: Option<&'a sunrise_level::chunk_streamer::ChunkState>,
    pub ticking: Option<&'a crate::ticket_levels::Levels>,
}

/// One level's columns lit but not ready to send yet, with where each stood when last asked.
#[derive(Default)]
pub(super) struct Waiters {
    stand: crate::fast_hash::FxHashMap<(i32, i32), Readiness>, // LOOKUP
    /// Those entered (`wait`) since the last poll: each stands as `Held` until a poll asks it.
    unasked: Vec<(i32, i32)>,
    /// What the last poll asked against: while it holds on a `tracked` level, only events move one.
    asked: Option<PollInputs>,
    /// The level keeps its send readiness (`ChunkMap::track_send_ready`): each lit column is an event.
    tracked: bool,
}

/// What readiness reads besides lit columns: the chunks', proto chunks' and ticket levels' revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PollInputs {
    members: u64,
    protos: Option<u64>,
    tickets: Option<u64>,
}

impl PollInputs {
    fn of(
        world: &World,
        streaming: Option<&sunrise_level::chunk_streamer::ChunkState>,
        ticking: Option<&crate::ticket_levels::Levels>,
    ) -> Self {
        Self {
            members: world.chunks.membership_revision(),
            protos: streaming.map(sunrise_level::chunk_streamer::ChunkState::proto_revision),
            tickets: ticking.map(crate::ticket_levels::Levels::revision),
        }
    }
}

impl Waiters {
    /// Chunk `key`, lit but not ready, waits as `Held` unless it waits; the next poll asks it.
    pub(super) fn wait(&mut self, key: (i32, i32)) {
        let mut entered = false;
        self.stand.entry(key).or_insert_with(|| {
            entered = true;
            Readiness::Held
        });
        if entered {
            self.unasked.push(key);
        }
    }

    /// The level's send readiness kept (`on`) or dropped: a change has the next poll ask them all.
    fn track(&mut self, on: bool) {
        if self.tracked != on {
            self.tracked = on;
            self.asked = None;
        }
    }

    /// One poll's [`arrivals`]: one no event touches moves only if `now` changed or it is unasked.
    fn poll(
        &mut self,
        became: &mut Vec<((i32, i32), Readiness)>,
        events: &[(i32, i32)],
        now: PollInputs,
        stands: impl Fn((i32, i32), &dyn Fn((i32, i32)) -> bool) -> Readiness,
    ) {
        let unasked = std::mem::take(&mut self.unasked);
        let only_unasked = self.tracked && self.asked == Some(now);
        self.asked = Some(now);
        let only = only_unasked.then_some(unasked.as_slice());
        arrivals(&mut self.stand, became, events, only, stands);
    }
}

/// Whether chunk `key`, standing at `r`, goes to `g` now (`markChunkPendingToSend`): in its view a
/// ready one, or for a held arrival a full one (it holds no ticket yet: `rebuild_chunk_tickets`
/// takes the placed players, so its columns don't tick until it is placed, and its client waits for
/// them); past its view one an area keeps (`viewed_levels::own`), full or ready. One it was sent
/// already doesn't go again.
fn goes_to(g: &super::guest::Guest, in_view: bool, key: (i32, i32), r: Readiness) -> bool {
    let wanted = match r {
        Readiness::Ready => in_view || g.viewed.own.sends(key),
        Readiness::Loaded if in_view => g.held && !g.placed,
        Readiness::Loaded => g.viewed.own.sends(key),
        Readiness::Held | Readiness::NotYet => false,
    };
    wanted && !g.sent_chunks.contains(&key)
}

/// The 3×3 around (x, z), x-outer, z-inner.
fn square(x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
    (-1..=1).flat_map(move |dx| (-1..=1).map(move |dz| (x + dx, z + dz)))
}

/// Chunk `key` asked where it stands now (`now`): ready, it leaves the waiters and joins `became`;
/// full past the view, it joins `became` the first time and keeps waiting; else it waits while
/// lit.
fn ask(
    waiting: &mut crate::fast_hash::FxHashMap<(i32, i32), Readiness>, // LOOKUP
    became: &mut Vec<((i32, i32), Readiness)>,
    key: (i32, i32),
    now: Readiness,
) {
    match now {
        Readiness::Ready => {
            waiting.remove(&key);
            became.push((key, now));
        }
        Readiness::Loaded => {
            if waiting.insert(key, now) != Some(now) {
                became.push((key, now));
            }
        }
        Readiness::Held => {
            waiting.insert(key, now);
        }
        Readiness::NotYet => {
            waiting.remove(&key);
        }
    }
}

/// One poll's columns in the order `ChunkMap.onChunkReadyToSend` gives them (`Hub::poll_ready`):
/// first the waiters no column of the poll can complete (their ticket level, a proto chunk the
/// level stopped finishing), in key order; then each column in the order it came in lit
/// (`events`), and the waiters it was the last FULL neighbour of (x-outer, z-inner), as vanilla's
/// range future completes with its last neighbour. `stands` says where a chunk stood with the
/// columns its second argument names (those after the one asked for) not in yet.
fn arrivals(
    waiting: &mut crate::fast_hash::FxHashMap<(i32, i32), Readiness>, // LOOKUP
    became: &mut Vec<((i32, i32), Readiness)>,
    events: &[(i32, i32)],
    // `Some`: the only waiters away from the events that can have moved since they were asked.
    only: Option<&[(i32, i32)]>,
    stands: impl Fn((i32, i32), &dyn Fn((i32, i32)) -> bool) -> Readiness,
) {
    // LOOKUP
    let at: crate::fast_hash::FxHashMap<(i32, i32), usize> = events
        .iter()
        .enumerate()
        .map(|(i, &key)| (key, i))
        .collect();
    let apart = |&(x, z): &(i32, i32)| !square(x, z).any(|n| at.contains_key(&n));
    let mut held: Vec<_> = match only {
        // ORDER-FREE: `held` is sorted into key order below.
        None => waiting.keys().copied().filter(apart).collect(),
        Some(keys) => keys
            .iter()
            .copied()
            .filter(|key| waiting.contains_key(key) && apart(key))
            .collect(),
    };
    held.sort_unstable();
    for key in held {
        ask(waiting, became, key, stands(key, &|_| false));
    }
    for (i, &column) in events.iter().enumerate() {
        let later = |n: (i32, i32)| at.get(&n).is_some_and(|&j| j > i);
        let (x, z) = column;
        for key in std::iter::once(column).chain(square(x, z).filter(|&n| n != column)) {
            if key == column || waiting.contains_key(&key) {
                ask(waiting, became, key, stands(key, &later));
            }
        }
    }
}

/// Where a chunk stands for sending (`send_ready`'s parts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    Ready,
    /// Lit with its 3×3, but its ticket level isn't ticking: an area may send it past the view
    /// (`viewed_levels::own`, a Sunrise client's), the view may not yet. Asked again at each poll.
    Loaded,
    /// Lit, but a neighbour isn't at FULL yet: asked again at each poll.
    Held,
    NotYet,
}
fn readiness(
    world: &World,
    streaming: Option<&sunrise_level::chunk_streamer::ChunkState>,
    ticking: Option<&crate::ticket_levels::Levels>,
    key: (i32, i32),
) -> Readiness {
    readiness_before(world, streaming, ticking, key, &|_| false)
}

/// [`readiness`] as it stood before the columns `later` names came in lit (a poll's later
/// events, `Hub::poll_ready`): none of them counts yet, the column itself or a neighbour.
fn readiness_before(
    world: &World,
    streaming: Option<&sunrise_level::chunk_streamer::ChunkState>,
    ticking: Option<&crate::ticket_levels::Levels>,
    (x, z): (i32, i32),
    later: &dyn Fn((i32, i32)) -> bool,
) -> Readiness {
    if !world.chunks.get(&(x, z)).is_some_and(|c| c.lit) || later((x, z)) {
        return Readiness::NotYet;
    }
    let ticking_here = ticks(ticking, (x, z));
    // Every neighbour of a chunk at a ticking level is at FULL's level or lower, so
    // `prepareTickingChunk` waits for each at FULL: a lit column. A decorated proto chunk stands
    // only for a neighbour of a column that isn't ticking (one an area keeps past the view), where
    // vanilla keeps it below FULL: its ticket level past FULL's. (With no ticket levels every
    // column ticks.)
    let below_full = |x: i32, z: i32| match (streaming, ticking) {
        (Some(streaming), Some(levels)) if !ticking_here => {
            !levels.loaded_full(x, z) && streaming.proto_sections(x, z).is_some()
        }
        _ => false,
    };
    let around = streaming.is_none() || {
        sunrise_level::chunk_streamer::full_around(world, below_full, (x, z))
            && square(x, z).all(|n| !later(n))
    };
    match (around, ticking_here) {
        (true, true) => Readiness::Ready,
        (true, false) => Readiness::Loaded,
        (false, _) => Readiness::Held,
    }
}

/// The level's columns a tick's batches send, each once, with the number of batches taking it.
#[derive(Default)]
struct Columns<'w> {
    chunks: Vec<&'w Chunk>,
    uses: Vec<usize>,
    // LOOKUP
    index: crate::fast_hash::FxHashMap<(i32, i32), usize>,
}

impl<'w> Columns<'w> {
    fn add(&mut self, chunk: &'w Chunk) -> usize {
        let j = *self.index.entry((chunk.x, chunk.z)).or_insert_with(|| {
            self.chunks.push(chunk);
            self.uses.push(0);
            self.chunks.len() - 1
        });
        self.uses[j] += 1;
        j
    }
}

/// What a level's players were last told of its weather.
#[derive(Clone, Copy)]
pub(in crate::lan) struct LevelSync {
    pub(in crate::lan) weather: (bool, f32, f32),
}

impl Default for LevelSync {
    fn default() -> Self {
        Self {
            weather: (false, 0.0, 0.0),
        }
    }
}

impl Hub {
    pub fn new(
        lan: Lan,
        sync: Arc<SyncData>,
        encoder: ChunkEncoder,
        config: HubConfig,
        loop_context: Arc<LoopContext>,
    ) -> Self {
        let default_mob_variants =
            Mutex::new((Arc::clone(&sync), DefaultMobVariants::resolve(&sync)));
        Self {
            payload_player_epoch: None,
            lan,
            config,
            loop_context,
            encoder,
            guests: Default::default(),
            sync,
            default_mob_variants,
            rule_registry: crate::gamerules::rule_registry(),
            ticks: 0,
            sound_seeds: Mutex::new(crate::random_source::create()),
            sound_order: Mutex::default(),
            immediate_respawn: false,
            reduced_debug_info: false,
            limited_crafting: false,
            movement_checks: (true, true),
            move_solids: Vec::new(),
            move_boxes: Mutex::default(),
            singleplayer_owner: None,
            allow_commands: false,
            flat_world: false,
            debug_world: false,
            riding: Default::default(),
            console_rider: None,
            equipment_sent: Default::default(),
            ticking: (20.0, false),
            stepping: 0,
            ops: Default::default(),
            entity_range_percent: 100,
            spawn_protection: 0,
            chat_spam_threshold: 0,
            command_spam_threshold: 0,
            admin_feedback_to_ops: true,
            levels: levels::HubRows::new(),
            level_ids: Default::default(),
            clocks: Default::default(),
            staged_clocks: Vec::new(),
            sync_generation: 0,
            item_ids: Default::default(),
            entity_types: Default::default(),
            track_riders: Vec::new(),
            entity_out: Vec::new(),
            track_guests: Vec::new(),
            track_viewer_conns: Vec::new(),
            track_present: Default::default(),
            track_gone: Vec::new(),
            player_attributes_ready: Default::default(),
            mod_commands: (serde_json::Value::Null, None),
            selector_tokens: Vec::new(),
            native_menu_events: Vec::new(),
            chunk_watches: ChunkWatchLog::default(),
            packet_drain: None,
            pending_kicks: Vec::new(),
            departing: None,
            moves_listened: false,
            section_events: Vec::new(),
            accepted_seats: Default::default(),
            dispatch_move_effects: false,
            transfers: None,
            native_tracking: Vec::new(),
            players_after_tracking: false,
            tracking_after_sounds: Vec::new(),
            attachment_snapshots: Vec::new(),
            sync_attachments: false,
            attachment_codec_context: sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
            native_advancement_grants: Vec::new(),
            native_reload_pending: false,
            mods_loaded: false,
            hidden: Default::default(),
            teams: Vec::new(),
            nicknames: std::collections::BTreeMap::new(),
            former_names: Default::default(),
            viewed: Default::default(),
        }
    }

    pub fn level_of(&self, dimension: &str) -> Option<HubLevelId> {
        self.level_ids.get(dimension).copied()
    }

    /// The live row `id` names: `None` for another hub's id, an older `row_gen`, or a row not `Live`.
    pub fn level(&self, id: HubLevelId) -> Option<&levels::HubLevel> {
        self.levels.get(id)
    }

    /// The live row `id` names; the caller holds an id the hub handed out this tick.
    pub(in crate::lan) fn row(&self, id: HubLevelId) -> &levels::HubLevel {
        &self.levels[id]
    }

    /// This hub's process-unique identity, carried by every `HubLevelId` it mints.
    pub fn identity(&self) -> levels::HubIdentity {
        self.levels.identity()
    }

    /// The negotiated registries; `replace_sync` is the one way to change them.
    pub fn sync(&self) -> &Arc<SyncData> {
        &self.sync
    }

    /// Bumped by every `replace_sync`, for caches built from the negotiated registries.
    pub fn sync_generation(&self) -> u64 {
        self.sync_generation
    }

    /// The one setter of `sync` for play and later configurations; a refused clock remap keeps the negotiated clock registry so every client reads the ids `SetTime` encodes.
    pub fn replace_sync(
        &mut self,
        new: Arc<SyncData>,
    ) -> Result<(), clock_sync::ClockRemapRefused> {
        let kept = self.clocks.check_remap(&new);
        let new = match kept {
            Ok(()) => new,
            Err(_) => Arc::new(new.keep_registry(clock_sync::WORLD_CLOCK_REGISTRY, &self.sync)),
        };
        self.lan.shared.set_sync(new.clone());
        self.sync = new;
        self.sync_generation = self.sync_generation.wrapping_add(1);
        kept
    }

    pub fn guest(&self, conn: u32) -> Option<&Guest> {
        self.guests.get(self.guests.connection_index(conn)?)
    }
    /// The incarnation of the connection now on `conn`, if any.
    pub fn conn_incarnation(&self, conn: u32) -> Option<super::track::ConnIncarnation> {
        self.guest(conn).map(Guest::incarnation)
    }

    /// The guest on `conn` only if it is exactly this incarnation: a reused number never matches a stale one.
    pub fn guest_exact(
        &self,
        conn: u32,
        incarnation: super::track::ConnIncarnation,
    ) -> Option<&Guest> {
        self.guest(conn).filter(|g| g.incarnation() == incarnation)
    }

    pub fn update_guest<T>(
        &mut self,
        conn: u32,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> Option<T> {
        self.guests.update_connection(conn, update)
    }

    /// The guest on `conn` with its record's items and body: the read shape of reach and projection.
    pub fn guest_read<'a>(
        &'a self,
        conn: u32,
        players: &'a impl PlayerProgress,
    ) -> Option<GuestRead<'a>> {
        GuestRead::of(self.guest(conn)?, players)
    }

    /// The body of guest `i`, as its record holds it.
    fn body_of<'a>(&self, i: usize, players: &'a impl PlayerBodies) -> BodyPartsRef<'a> {
        players.body_view(self.guests[i].player).expect(NO_RECORD)
    }

    /// The progression of guest `i`, as its record holds it.
    fn progress_of<'a>(&self, i: usize, players: &'a impl PlayerProgress) -> ProgressPartsRef<'a> {
        players
            .progress_view(self.guests[i].player)
            .expect(NO_RECORD)
    }

    /// The network id of a name in a built-in or synchronized registry.
    pub fn registry_id(&self, registry: &str, name: &str) -> Option<i32> {
        self.sync.id(registry, name)
    }

    /// The network id of `minecraft:<path>` without allocating for ordinary lengths.
    pub fn registry_id_minecraft(&self, registry: &str, path: &str) -> Option<i32> {
        const PREFIX: &[u8] = b"minecraft:";
        let mut buf = [0u8; 96];
        let total = PREFIX.len() + path.len();
        if total <= buf.len() {
            buf[..PREFIX.len()].copy_from_slice(PREFIX);
            buf[PREFIX.len()..total].copy_from_slice(path.as_bytes());
            if let Ok(full) = std::str::from_utf8(&buf[..total]) {
                return self.sync.id(registry, full);
            }
        }
        self.sync.id(registry, &format!("minecraft:{path}"))
    }

    /// Cached default variant ids for the active `self.sync`, refreshed if `self.sync` changed.
    pub fn default_mob_variants(&self) -> DefaultMobVariants {
        let mut cache = self
            .default_mob_variants
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !Arc::ptr_eq(&cache.0, &self.sync) {
            cache.0 = Arc::clone(&self.sync);
            cache.1 = DefaultMobVariants::resolve(&self.sync);
        }
        cache.1
    }

    /// The name of a network id in a built-in registry.
    pub fn registry_name(&self, registry: &str, id: i32) -> Option<&str> {
        self.sync.builtin.get(registry)?.name(id)
    }

    pub fn item_id(&mut self, item: &Arc<str>) -> i32 {
        if let Some(id) = self.item_ids.get(item) {
            return *id;
        }
        let id = self
            .sync
            .builtin
            .get("minecraft:item")
            .and_then(|i| i.id(item))
            .unwrap_or(0);
        self.item_ids.insert(item.clone(), id);
        id
    }
    pub fn stack(&mut self, s: &Option<ItemStack>) -> Option<sunrise_protocol::item::Stack> {
        self.stack_projecting(s, &|_| ())
    }

    pub(super) fn stack_projecting(
        &mut self,
        s: &Option<ItemStack>,
        projected: &dyn Fn(&sunrise_world::component_value::consume_effects::Admitted),
    ) -> Option<sunrise_protocol::item::Stack> {
        let source = s.as_ref()?;
        self.item_id(&source.item);
        Some(self.stack_encoder().encode(source, projected))
    }

    fn stack_encoder(&self) -> StackEncoder<'_> {
        StackEncoder {
            sync: &self.sync,
            ids: &self.item_ids,
            items: &self.encoder.items,
        }
    }

    /// `PlayerList.broadcastAll`: send a packet to every placed player.
    pub fn broadcast(&self, packet: &C) {
        self.broadcast_to(packet, self.online_players());
    }
    /// [`Self::broadcast`] to the held players as well, which keep a picture of
    /// the players and the entities while they wait for their hand-over.
    pub fn broadcast_watching(&self, packet: &C) {
        self.broadcast_to(
            packet,
            self.guests
                .simulation_iter()
                .filter(|g| g.participates_online() && (g.placed || g.held)),
        );
    }
    fn broadcast_to<'g>(&self, packet: &C, guests: impl IntoIterator<Item = &'g Guest>) {
        let mut body = None;
        for g in guests {
            if let C::RemoveEntities(p) = packet {
                self.send_ordered_removal(g, &p.ids);
            } else {
                g.sender
                    .send(body.get_or_insert_with(|| packet.encode()).clone());
            }
        }
    }
    /// MinecraftServer.onGameRuleChanged: every player is told when
    /// `immediate_respawn` changes; a joining player's Login carries it.
    pub fn set_immediate_respawn(&mut self, on: bool) {
        if self.immediate_respawn != on {
            self.immediate_respawn = on;
            self.broadcast(&C::GameEvent(play::GameEvent {
                event: game_event::IMMEDIATE_RESPAWN,
                param: if on { 1.0 } else { 0.0 },
            }));
        }
    }
    /// MinecraftServer.onGameRuleChanged: every player gets entity event 22
    /// (reduced) or 23 (full) for themselves when `reduced_debug_info`
    /// changes; a joining player's Login carries it.
    pub fn set_reduced_debug_info(&mut self, on: bool) {
        if self.reduced_debug_info != on {
            self.reduced_debug_info = on;
            for g in self.guests.iter().filter(|g| g.placed) {
                g.send(&C::EntityEvent(play::EntityEvent {
                    id: g.entity_id,
                    event: if on { 22 } else { 23 },
                }));
            }
        }
    }
    /// `MinecraftServer.onGameRuleChanged`: every player is told when
    /// `limited_crafting` changes; a joining player's Login carries it.
    pub fn set_limited_crafting(&mut self, on: bool) {
        if self.limited_crafting != on {
            self.limited_crafting = on;
            self.broadcast(&C::GameEvent(play::GameEvent {
                event: game_event::LIMITED_CRAFTING,
                param: if on { 1.0 } else { 0.0 },
            }));
        }
    }
    /// PlayerList.setViewDistance: every player is told the new radius,
    /// and each one's chunks follow it, up to what they asked for
    /// (ChunkMap.getPlayerViewDistance).
    pub fn set_view_distance(&mut self, distance: i32) {
        self.config.view_distance = distance;
        self.broadcast(&C::SetChunkCacheRadius(play::Distance { distance }));
        let effective = effective_view_distance(distance);
        self.guests.update_all(|g| {
            g.view_distance = i32::from(g.info.view_distance).clamp(2, effective);
            g.view_dirty = true;
        });
    }
    /// PlayerList.setSimulationDistance.
    pub fn set_simulation_distance(&mut self, distance: i32) {
        self.config.simulation_distance = distance;
        self.broadcast(&C::SetSimulationDistance(play::Distance { distance }));
    }
    /// Resolve a player attachment holder in the level in place.
    pub fn holder_guest(&self, uuid: u128, dimension: &str) -> Option<&Guest> {
        self.guests
            .iter()
            .find(|g| self.online(g) && g.uuid == uuid)
            .or_else(|| {
                self.guests.iter().find(|g| {
                    g.placed
                        && g.uuid == uuid
                        && !g.participates_online()
                        && g.dimension == dimension
                })
            })
    }

    /// Placed network players in join order.
    pub fn online_players(&self) -> impl Iterator<Item = &Guest> {
        self.guests.simulation_iter().filter(|g| self.online(g))
    }
    /// Whether `g` is a placed network player, or the one whose logout the mods are hearing.
    pub fn online(&self, g: &Guest) -> bool {
        (g.placed || self.departing == Some(g.conn)) && g.participates_online()
    }
    /// The number of network guests, including those still joining.
    pub fn online_count(&self) -> usize {
        self.guests
            .simulation_iter()
            .filter(|g| g.participates_online())
            .count()
    }
    /// Whether an online guest is placed in `level`.
    pub fn here(&self, level: HubLevelId, g: &Guest) -> bool {
        g.placed_in(self.row(level).key.id())
    }
    /// Senders of the clients that see this attachment holder and negotiated sync.
    /// Entity deltas follow the same tracker as pairing, including held viewers.
    /// Own-player, level, chunk and block-entity routing otherwise stays unchanged.
    pub fn attachment_recipients(
        &self,
        level: HubLevelId,
        holder: Holder,
    ) -> Vec<super::PlayerSender> {
        self.attachment_recipient_rows(level, holder)
            .map(|guest| guest.sender.clone())
            .collect()
    }
    /// The eligible guest rows, for per-pairing cutoffs on ordered updates.
    pub fn attachment_recipient_rows(
        &self,
        level: HubLevelId,
        holder: Holder,
    ) -> impl Iterator<Item = &Guest> {
        let dimension = self.row(level).key.id();
        let owner = match holder {
            Holder::Player(uuid) => self.holder_guest(uuid, dimension),
            _ => None,
        };
        self.guests.iter().filter(move |g| {
            let sees = match holder {
                Holder::Entity(id) => self.watches(level, g) && g.tracker.is_tracking(id as i32),
                Holder::Player(_) => owner.is_some_and(|o| {
                    (g.conn == o.conn && g.participates_online())
                        || (self.watches(level, g) && g.tracker.is_tracking(o.entity_id))
                }),
                Holder::Level => self.here(level, g),
                Holder::Chunk([x, z]) => self.here(level, g) && g.sent_chunks.contains(&(x, z)),
                Holder::BlockEntity([x, _, z]) => {
                    self.here(level, g) && g.sent_chunks.contains(&(x >> 4, z >> 4))
                }
                _ => false,
            };
            sees && g.negotiated_attachment_sync()
        })
    }

    /// How many passes `level`'s entity tracking has run (None before its first).
    pub fn tracking_ticks(&self, level: HubLevelId) -> Option<u32> {
        let row = self.row(level);
        let ticks = row.entities.ticks();
        (ticks > 0 || !row.standalone_order.is_empty()).then_some(ticks)
    }
    /// Whether a guest is sent `level`: the players placed in it, and
    /// the held ones, which look at it without being part of it.
    pub fn watches(&self, level: HubLevelId, g: &Guest) -> bool {
        g.watches_level(self.row(level).key.id())
    }
    /// The chunk under each player `level` has to keep loaded: the players placed in
    /// it and the held ones, which are sent its chunks too ([`Self::watches`]), whose `loads`
    /// says so (a spectator may not load chunks). A server with only a held player must load
    /// and generate the world around it, or the player waits for ever for its world.
    pub fn loading_chunks<'a>(
        &'a self,
        level: HubLevelId,
        loads: impl Fn(&Guest) -> bool + 'a,
        players: &'a impl PlayerBodies,
    ) -> impl Iterator<Item = (i32, i32)> + 'a {
        self.guests
            .simulation_iter()
            .filter(move |g| self.watches(level, g) && loads(g))
            .map(move |g| g.chunk(players.body_view(g.player).expect(NO_RECORD)))
    }
    /// `PlayerList.broadcastAll(packet, dimension)`, for any level.
    pub fn broadcast_in_level(&self, dimension: &str, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| g.watches_level(dimension))
        {
            g.sender
                .send(body.get_or_insert_with(|| packet.encode()).clone());
        }
    }
    /// `DedicatedServer.sendLowDiskSpaceWarning`: the players with
    /// `PermissionLevel.ADMINS` (3) or more get `ClientboundLowDiskSpaceWarningPacket`.
    pub fn send_low_disk_space_warning(&self, players: &impl PlayerRecords) {
        let body = C::LowDiskSpaceWarning(sunrise_protocol::packets::Empty).encode();
        for g in self
            .guests
            .iter()
            .filter(|g| g.placed && permission_of(g, players) >= 3)
        {
            g.sender.send(body.clone());
        }
    }
    pub fn broadcast_except(&self, conn: u32, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| g.placed && g.conn != conn && g.participates_online())
        {
            g.sender
                .send(body.get_or_insert_with(|| packet.encode()).clone());
        }
    }

    /// Disconnects the held player `uuid` and nothing else: no save (it was
    /// never placed), no word to anyone (no one was told of it). Returns whether
    /// there was one.
    pub fn drop_held(&mut self, uuid: u128) -> bool {
        let Some(index) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.held && !g.placed)
        else {
            return false;
        };
        self.guests.update(index, |g| {
            // Neither a confirm nor an import may take it while its connection closes.
            g.imported = false;
            if g.left_reason.is_empty() {
                g.left_reason = "dropped before its hand-over".to_owned();
            }
            g.sender
                .disconnect(translatable("multiplayer.disconnect.generic", &[]));
            true
        })
    }

    /// Lets go of what a proxy that stopped answering left behind: the players
    /// it said would come and did not, the held players whose hand-over never
    /// finished, and the freezes no hand-over ended. None may last for ever, and
    /// a held player goes without a word to anyone, since no one was told of it.
    fn expire_arrivals(&mut self, events: &mut Vec<HostEvent>, players: &mut impl PlayerBodies) {
        // Off: nothing to do (and no player can be frozen).
        let Some(transfers) = &self.transfers else {
            return;
        };
        for uuid in transfers.table().expire(std::time::Instant::now()) {
            events.push(HostEvent::Warn(format!(
                "player {} was expected from another server and never came",
                sunrise_protocol::crypto::uuid_string(uuid)
            )));
        }
        let (max, max_hold) = (
            transfers.settings.max_freeze_ticks,
            transfers.settings.max_hold_ticks,
        );
        // Not one already kicked or dropped: its connection may take a while to close,
        // and it must not be kicked (and reported) again on every tick.
        let stale: Vec<u32> = self
            .guests
            .iter()
            .filter(|g| {
                g.held
                    && !g.placed
                    && g.left_reason.is_empty()
                    && super::arrivals::held_too_long(g.held_since, self.ticks, max_hold)
            })
            .map(|g| g.conn)
            .collect();
        for conn in stale {
            if let Some(g) = self.guest(conn) {
                events.push(HostEvent::Warn(format!(
                    "{} was held for {max_hold} ticks and the hand-over never finished: dropped",
                    g.name,
                )));
            }
            self.kick(conn, translatable("disconnect.timeout", &[]));
        }
        self.guests.update_all(|g| {
            let Some(h) = &g.handover else {
                return;
            };
            // A frozen player takes no damage, but the void and `/kill` still kill: its
            // record is then not what is left of it, and `player-release moved` must fail.
            if players.body_view(g.player).expect(NO_RECORD).death.dead {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} died while frozen for a hand-over: the hand-over is over",
                    g.name,
                )));
            } else if super::arrivals::frozen_too_long(h.since, self.ticks, max) {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} was frozen for a hand-over for {max} ticks and nothing finished it: let go",
                    g.name,
                )));
            }
        });
    }

    /// `PlayerList.isOp`: an entry of the operator list, a level-0 one too, or
    /// the integrated server's owner while the world allows commands (the
    /// owner's entry is kept at level 0 while it does not). Opening a world to
    /// LAN with commands raises the guests' permission level; it does not make
    /// them operators.
    pub fn is_op(&self, uuid: u128) -> bool {
        if self.config.integrated && self.singleplayer_owner == Some(uuid) {
            return self.ops.get(&uuid).is_some_and(|&level| level > 0);
        }
        self.ops.contains_key(&uuid)
    }

    /// Whether a player of `permission` sees the player `uuid`: not one a
    /// native mod hid from players below a higher level.
    pub fn sees(&self, permission: u8, uuid: u128) -> bool {
        self.hidden
            .get(&uuid)
            .is_none_or(|&level| permission >= level)
    }

    /// The player lists after `hidden` or a permission changed: each placed
    /// player loses the players hidden from it (ClientboundPlayerInfoRemove)
    /// and gets back those it sees again (an ADD_PLAYER entry). A change
    /// checks the client's entity pairs again, so the tracker follows too.
    /// Nothing runs while nobody is hidden.
    fn sync_hidden(&mut self, players: &impl PlayerRecords) {
        if self.hidden.is_empty() && self.guests.iter().all(|g| g.tab_hidden.is_empty()) {
            return;
        }
        let candidates: Vec<usize> = (0..self.guests.len())
            .filter(|&j| {
                let u = self.guests[j].uuid;
                self.guests[j].placed
                    && self.guests[j].participates_online()
                    && (self.hidden.contains_key(&u)
                        || self.guests.iter().any(|g| g.tab_hidden.contains(&u)))
            })
            .collect();
        for i in 0..self.guests.len() {
            if !self.guests[i].placed || !self.guests[i].participates_online() {
                continue;
            }
            for &j in &candidates {
                let (viewer, other) = (&self.guests[i], &self.guests[j]);
                if i == j {
                    continue;
                }
                let hide = !self.sees(permission_of(viewer, players), other.uuid);
                if hide == viewer.tab_hidden.contains(&other.uuid) {
                    continue;
                }
                let packet = if hide {
                    C::PlayerInfoRemove(play::PlayerInfoRemove {
                        uuids: vec![other.uuid],
                    })
                } else {
                    C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                        actions: Self::INFO_ACTIONS,
                        entries: vec![self.player_info(
                            other.uuid,
                            &other.name,
                            game_mode_of(other, players),
                            other.latency.load(Ordering::Relaxed),
                        )],
                    })
                };
                let uuid = other.uuid;
                self.guests.update(i, |viewer| {
                    viewer.send(&packet);
                    if hide {
                        viewer.tab_hidden.insert(uuid);
                    } else {
                        viewer.tab_hidden.remove(&uuid);
                    }
                    viewer.moved = true;
                });
            }
        }
    }

    fn player_info(&self, uuid: u128, name: &str, mode: i32, latency: i32) -> play::PlayerInfo {
        let guest = self
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.participates_online());
        play::PlayerInfo {
            uuid,
            name: Some(name.to_owned()),
            properties: guest
                .map(|g| {
                    listed_properties(
                        &g.properties,
                        self.singleplayer_owner == Some(g.uuid),
                        self.lan.shared.config.owner_profile.as_deref(),
                    )
                })
                .unwrap_or_default(),
            chat_session: guest.and_then(|g| g.chain.session()).map(|s| s.data()),
            game_mode: Some(mode),
            listed: Some(true),
            latency: Some(latency),
            display_name: Some(self.tab_list_name(uuid, name)),
            list_order: Some(0),
            show_hat: Some(guest.is_none_or(|g| g.info.model_customisation & 0x40 != 0)),
        }
    }
    /// ServerPlayer.getTabListDisplayName: the nickname, if any, as mods format it.
    fn tab_list_name(&self, uuid: u128, name: &str) -> Option<Tag> {
        let mut display_name = self.nicknames.get(&uuid).map(crate::text::Text::literal);
        native_player_tab_list_name_format(&self.loop_context, uuid, name, &mut display_name);
        display_name.map(|text| crate::scoreboard::component_tag(&text.component()))
    }
    /// ClientboundPlayerInfoUpdatePacket.createPlayerInitializing: every action.
    const INFO_ACTIONS: u8 = 0xFF;

    // ---- joining -------------------------------------------------------

    /// The new row's connection, or `None` when the slab is full and the player was refused.
    fn admit(
        &mut self,
        j: super::Joined,
        ctx: &mut TickCtx,
        slab: &mut (impl PlayerSlab + PlayerBodies),
    ) -> Option<u32> {
        // The game's ids are taken by incrementing first: the current value
        // is the last id in use (the host's own, right after opening to LAN).
        let entity_id = *ctx.next_entity as i32 + 1;
        let conn = j.conn;
        let identity = ActorIdentity {
            conn,
            uuid: j.uuid,
            entity_id,
            fake: false,
            name: j.name.as_str().into(),
        };
        let Ok(player) = slab.allocate(identity) else {
            j.sender
                .disconnect(translatable("multiplayer.disconnect.server_full", &[]));
            return None;
        };
        *ctx.next_entity += 1;
        slab.body_parts(player).expect(NO_RECORD).seed(ctx.spawn);
        let default_mode =
            GameMode::from_id(self.config.default_game_mode).unwrap_or(GameMode::Survival);
        let mut guest = Guest::new(
            player,
            j,
            entity_id,
            ctx.spawn,
            effective_view_distance(self.config.view_distance),
        );
        self.bind_raw_player(&guest);
        guest.last_action_tick = self.ticks;
        let permission = self.default_permission(guest.uuid, &guest.name);
        {
            let mut mode = slab.mode_parts(player).expect(NO_RECORD);
            mode.set_mode(default_mode);
            mode.abilities.update_for_mode(default_mode.id());
            *mode.permission = permission;
        }
        guest.joined_tick = self.ticks;
        guest.dimension = self.row(ctx.level).key.id().to_owned();
        self.guests.push(guest, slab);
        Some(conn)
    }

    /// The permission level a player gets: on an integrated server, vanilla's
    /// `IntegratedServer.getProfilePermissions` / `getCustomPermissionLevel`;
    /// on a dedicated server, its operator list (`ops`).
    pub fn default_permission(&self, uuid: u128, name: &str) -> u8 {
        if self.config.integrated {
            let owner = self
                .lan
                .shared
                .config
                .singleplayer_profile
                .as_ref()
                .map(|(owner, owner_uuid)| (owner.as_str(), *owner_uuid));
            integrated_profile_permission(
                owner,
                self.allow_commands,
                self.config.guest_commands,
                &self.ops,
                uuid,
                name,
            )
        } else {
            self.ops.get(&uuid).copied().unwrap_or(0)
        }
    }

    /// PlayerList.placeNewPlayer up to the command-tree send.
    pub fn begin_player_join(
        &mut self,
        conn: u32,
        ctx: &TickCtx,
        players: &mut impl PlayerProgress,
    ) -> Option<usize> {
        let i = self.guests.connection_index(conn)?;
        if !self.guests[i].participates_online() {
            return None;
        }
        // A player whose login used up a proxy's expectation (`arrivals`, as the
        // login started) is held: it gets the whole join sequence, so it can build
        // its picture of the world, but no one else is told about it.
        if self.guests[i].expected {
            self.guests.update(i, |g| {
                g.held = true;
                g.held_since = self.ticks;
            });
        }
        let levels = self.level_keys();
        self.guests
            .update(i, |g| g.viewed.logged_in_with(levels.clone()));
        let g = &self.guests[i];
        g.send(&C::Login(play::Login {
            player_id: g.entity_id,
            hardcore: self.config.hardcore,
            levels,
            max_players: i32::try_from(self.lan.shared.max_players()).unwrap_or(i32::MAX),
            chunk_radius: self.config.view_distance,
            simulation_distance: self.config.simulation_distance,
            reduced_debug_info: self.reduced_debug_info,
            show_death_screen: !self.immediate_respawn,
            limited_crafting: self.limited_crafting,
            spawn: self.spawn_info(ctx.level, i, 0, ctx.sea_level, &*players),
            // MinecraftServer.usesAuthentication, enforceSecureProfile.
            online_mode: self.lan.shared.config.online.is_some(),
            enforces_secure_chat: self.enforces_secure_chat(),
        }));
        g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        g.send(&abilities_packet_of(g, &*players));
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: players.view(g.player).expect(NO_RECORD).selected as i32,
        }));
        // PlayerList.placeNewPlayer: ClientboundUpdateRecipesPacket.
        g.send(&raw(ids::UPDATE_RECIPES, self.sync.recipes.clone()));
        // OnDatapackSyncEvent.sendRecipes: the recipes the native mods asked
        // for, to a Sunrise client only.
        if g.brand == "sunrise" {
            super::recipes::send_content(g);
            super::recipes::advertise_viewer_channels(g);
        }
        // If a `/reload` committed between configuration and placement, resend the current
        // generation's tags before sending its data maps so negotiated peers never pair old
        // tag membership with new data-map rows.
        if g.sender.known_data_maps.is_some()
            && g.sender.config_sync_generation != 0
            && g.sender.config_sync_generation != self.sync.generation
        {
            g.send(&C::UpdateTags(self.sync.tags_for_brand(&g.brand)));
        }
        crate::data_map_net::sync_connection(&g.sender);
        self.send_permission_level(i, &*players);
        Some(i)
    }

    /// The rest of PlayerList.placeNewPlayer, after the player's command tree.
    pub fn finish_player_join(
        &mut self,
        i: usize,
        ctx: &TickCtx,
        players: &mut impl PlayerProgress,
    ) {
        let g = &self.guests[i];
        let mode = game_mode_of(g, &*players);
        let (conn, name, uuid, held) = (g.conn, g.name.clone(), g.uuid, g.held);
        self.send_initial_recipe_book(i, &*players);
        // PlayerList.placeNewPlayer broadcasts the join line before
        // players.add: the others read it, the newcomer doesn't (nor those
        // a native mod hides it from). A held player is not announced, and
        // not placed.
        if !held {
            let joined = C::SystemChat(play::SystemChat {
                content: self.joined_line(uuid, &name),
                overlay: false,
            })
            .encode();
            for g in self
                .guests
                .iter()
                .filter(|g| g.placed && g.conn != conn && g.participates_online())
            {
                if self.sees(permission_of(g, &*players), uuid) {
                    g.sender.send(joined.clone());
                }
            }
            self.guests.update(i, |guest| guest.placed = true);
            self.record_guest_joined(i, players);
            self.lan.shared.place_player(conn, uuid, name.clone());
        } else {
            self.lan.shared.hold_player(conn);
        }
        self.resend_teleport(i, None, players);
        let g = &self.guests[i];
        g.send(&C::ServerData(play::ServerData {
            motd: literal(&self.lan.shared.motd()),
            icon: self.lan.shared.config.favicon.clone(),
        }));
        // The player list: everyone already here, then the newcomer to all.
        let mut entries = Vec::new();
        // Players a native mod hid from the newcomer stay out of its list,
        // and a hidden newcomer out of theirs.
        let permission = permission_of(&self.guests[i], &*players);
        let mut hidden = Vec::new();
        for o in self
            .guests
            .iter()
            .filter(|o| o.conn != conn && o.placed && o.participates_online())
        {
            if !self.sees(permission, o.uuid) {
                hidden.push(o.uuid);
                continue;
            }
            entries.push(self.player_info(
                o.uuid,
                &o.name,
                game_mode_of(o, &*players),
                o.latency.load(Ordering::Relaxed),
            ));
        }
        self.guests.update(i, |g| g.tab_hidden.extend(hidden));
        self.guests[i].send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries,
        }));
        let newcomer = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries: vec![self.player_info(uuid, &name, mode, 0)],
        })
        .encode();
        if held {
            // Its own list has itself in it; the others' lists do not.
            self.guests[i].sender.send(newcomer);
        } else {
            let level = self.hidden.get(&uuid).copied();
            // A held player is shown the entities around it, so it must know the players
            // who join meanwhile, or its client drops their entity (`ClientPacketListener`
            // adds a player only with its list entry).
            self.guests.update_all(|g| {
                if (g.placed || g.held) && g.participates_online() {
                    if level.is_some_and(|l| permission_of(g, &*players) < l) {
                        g.tab_hidden.insert(uuid);
                    } else {
                        g.sender.send(newcomer.clone());
                    }
                }
            });
        }
        self.send_level_info(i, ctx, true, None);
        // ServerLevel.addNewPlayer: the chunk tracking starts at the player.
        let body = self.body_of(i, players);
        self.guests.update(i, |g| {
            let (cx, cz) = g.chunk(body);
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.last_reported = (body.body.position(), [body.yaw, body.pitch]);
        });
        self.send_active_effects(i, &*players);
        // ServerPlayer.sendPostEffects and initInventoryMenu.
        self.send_post_effects(i, &*players);
        self.send_inventory(i, players);
    }

    /// What an import changed, told to the held player's client the way a join tells it: game
    /// mode, abilities, held slot, a position to confirm, effects, inventory, and the player
    /// list as it is now (who came while it was held is in it).
    ///
    /// When the import moved the player to another chunk than the one its view was built around,
    /// the view is moved at once (the chunk centre is sent and the chunks out of reach are
    /// forgotten, as the next tick would do), and this returns true: the chunks around the new
    /// place are still to come, one batch at a time, and whoever reads them must wait for them.
    pub fn send_arrival_state(
        &mut self,
        i: usize,
        level: Option<LevelNow<'_>>,
        players: &mut impl PlayerProgress,
    ) -> bool {
        let (mode, conn, uuid) = {
            let g = &self.guests[i];
            (game_mode_of(g, &*players), g.conn, g.uuid)
        };
        // The effects the login sent from this server's own file and the import took away:
        // `send_active_effects` only adds, and the client would go on predicting with them.
        let gone: Vec<&'static str> = {
            let g = &self.guests[i];
            let effects = self.progress_of(i, &*players).effects;
            g.sent_effects
                .iter()
                .filter(|s| !effects.list.iter().any(|e| e.id == s.id))
                .map(|s| s.id)
                .collect()
        };
        for id in gone {
            if let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            {
                let g = &self.guests[i];
                g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                    id: g.entity_id,
                    effect,
                }));
            }
        }
        let recentered = self.guests[i]
            .center
            .is_some_and(|c| c != self.guests[i].chunk(self.body_of(i, players)));
        if recentered {
            match level.filter(|l| self.guests[i].watches_level(l.dimension)) {
                // `ChunkMap.move` after the readiness of the player's level, in place or parked.
                Some(l) => {
                    let lvl = self.level_of(l.dimension).expect(UNREGISTERED);
                    self.poll_ready(lvl, l.world, l.streaming, l.ticking);
                    let ready = |key| readiness(l.world, l.streaming, l.ticking, key);
                    self.update_view(lvl, i, Some(&ready), &mut *players);
                }
                // No level to ask: its next poll asks about the chunks that entered.
                None => {
                    let lvl = self
                        .level_of(&self.guests[i].dimension)
                        .expect(UNREGISTERED);
                    self.update_view(lvl, i, None, players);
                }
            }
        }
        let g = &self.guests[i];
        g.send(&abilities_packet_of(g, &*players));
        g.send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 4,
            entries: vec![play::PlayerInfo {
                uuid,
                game_mode: Some(mode),
                ..Default::default()
            }],
        }));
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::CHANGE_GAME_MODE,
            param: mode as f32,
        }));
        g.send(&abilities_packet_of(g, &*players));
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: players.view(g.player).expect(NO_RECORD).selected as i32,
        }));
        self.resend_teleport(i, None, players);
        self.send_active_effects(i, &*players);
        self.send_inventory(i, players);
        // The login sent the book of this server's file; the import may have brought another
        // (`ServerRecipeBook.sendInitialRecipeBook` replaces what the client has).
        self.send_initial_recipe_book(i, &*players);
        let permission = permission_of(&self.guests[i], &*players);
        let entries: Vec<_> = self
            .guests
            .iter()
            .filter(|o| {
                o.conn != conn
                    && o.placed
                    && o.participates_online()
                    && self.sees(permission, o.uuid)
            })
            .map(|o| {
                self.player_info(
                    o.uuid,
                    &o.name,
                    game_mode_of(o, &*players),
                    o.latency.load(Ordering::Relaxed),
                )
            })
            .collect();
        self.guests[i].send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries,
        }));
        recentered
    }

    /// Places the held player at `i`: it is simulated, shown to the others and takes part from
    /// the next tick, when its first tick does what a new player's does (health, experience,
    /// advancements). Everyone gets its player-list entry, since everyone will be sent its entity
    /// (a client adds a player's entity only with its list entry); `announce` is the join line.
    pub fn place_arrival(&mut self, i: usize, announce: bool, players: &mut impl PlayerBodies) {
        if !self.guests[i].held || self.guests[i].placed {
            return;
        }
        let (name, uuid, mode, conn) = {
            let g = &self.guests[i];
            (g.name.clone(), g.uuid, game_mode_of(g, &*players), g.conn)
        };
        if announce {
            let joined = C::SystemChat(play::SystemChat {
                content: self.joined_line(uuid, &name),
                overlay: false,
            })
            .encode();
            for g in self
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online() && g.conn != conn)
            {
                if self.sees(permission_of(g, &*players), uuid) {
                    g.sender.send(joined.clone());
                }
            }
        }
        let body = self.body_of(i, players);
        self.guests.update(i, |g| {
            g.held = false;
            g.imported = false;
            g.placed = true;
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.last_reported = (body.body.position(), [body.yaw, body.pitch]);
        });
        self.record_guest_joined(i, players);
        self.lan.shared.place_player(conn, uuid, name.clone());
        // The player list entry of the newcomer, to everyone placed or held (itself included).
        let newcomer = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries: vec![self.player_info(uuid, &name, mode, 0)],
        })
        .encode();
        let level = self.hidden.get(&uuid).copied();
        self.guests.update_all(|g| {
            if g.participates_online() && (g.placed || g.held) {
                if level.is_some_and(|l| permission_of(g, &*players) < l) {
                    g.tab_hidden.insert(uuid);
                } else {
                    g.sender.send(newcomer.clone());
                }
            }
        });
    }

    /// The guest index of the player `uuid` placed from the hand-over `id` (its import or
    /// confirmation committed): a retry of either, whose reply was lost, is answered the same.
    pub fn placed_arrival(&self, uuid: u128, id: u128) -> Option<usize> {
        self.guests
            .iter()
            .position(|g| g.uuid == uuid && g.placed && g.arrival_handover == Some(id))
    }

    /// The guest index of the held player `uuid` whose record of the hand-over `id` was
    /// imported, and that has not been dropped or kicked meanwhile.
    pub fn imported_arrival(&self, uuid: u128, id: u128) -> Result<usize, &'static str> {
        let Some(i) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.held && !g.placed)
        else {
            return Err("no player with that unique id is held");
        };
        let g = &self.guests[i];
        if !g.left_reason.is_empty() {
            Err("that player is leaving")
        } else if !g.imported {
            Err("that player is held but its record has not been imported")
        } else if g.arrival_handover != Some(id) {
            Err("that player's record is of another hand-over")
        } else {
            Ok(i)
        }
    }

    /// Places the held player `uuid` whose record was imported without placing it
    /// (`player-confirm`). Returns whether the others were told it came, as the import asked.
    ///
    /// What the client did since the import was not acted on, so it is put back where the
    /// server has it: the position to confirm again and the inventory.
    pub fn confirm_arrival(
        &mut self,
        uuid: u128,
        id: u128,
        players: &mut impl PlayerBodies,
    ) -> Result<bool, &'static str> {
        let i = self.imported_arrival(uuid, id)?;
        let announce = self.guests[i].arrival_announce;
        self.resend_teleport(i, None, players);
        self.send_inventory(i, players);
        self.place_arrival(i, announce, players);
        Ok(announce)
    }

    /// `ServerPlayer.sendPostEffects`: the player's `/posteffect` chains.
    pub fn send_post_effects(&mut self, i: usize, players: &impl PlayerProgress) {
        let Some(progress) = players.progress_view(self.guests[i].player) else {
            return;
        };
        let effects = progress.data.post_effects.clone();
        self.guests.update(i, |g| {
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects }));
        })
    }

    /// ClientboundUpdateMobEffectPacket for one of the guest's effects, told at `tick_count`.
    fn send_effect(
        &mut self,
        i: usize,
        e: &EffectInstance,
        blend: bool,
        tick_count: i32,
    ) -> Option<SentEffect> {
        self.send_entity_effect(i, self.guests[i].entity_id, e, blend)?;
        let flags = PlayerEffects::flags(e);
        Some(SentEffect {
            id: e.id,
            amplifier: e.amplifier,
            flags,
            duration: e.duration,
            tick_count,
        })
    }

    /// `new ClientboundUpdateMobEffectPacket(entityId, effect, blend)` to guest `i`, for its own
    /// effect or another entity's (`PlayerList.sendActiveEffects`). None for an effect the
    /// registry sync does not name.
    pub fn send_entity_effect(
        &self,
        i: usize,
        entity_id: i32,
        e: &EffectInstance,
        blend: bool,
    ) -> Option<()> {
        let effect = self
            .sync
            .id("minecraft:mob_effect", crate::brewing::namespaced(e.id))?;
        self.guests[i].send(&C::UpdateMobEffect(play::UpdateMobEffect {
            id: entity_id,
            effect,
            amplifier: e.amplifier,
            duration: e.duration,
            flags: PlayerEffects::flags(e) | if blend { 8 } else { 0 },
        }));
        Some(())
    }

    /// PlayerList.sendActivePlayerEffects: every effect, unblended, when the
    /// player is placed (or respawns).
    pub fn send_active_effects(&mut self, i: usize, players: &impl PlayerProgress) {
        let Some(progress) = players.progress_view(self.guests[i].player) else {
            return;
        };
        let held = progress.effects;
        let tick_count = held.tick_count;
        let effects = held.list.clone();
        let sent = effects
            .iter()
            .filter_map(|e| self.send_effect(i, e, false, tick_count))
            .collect();
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }

    /// ServerPlayer.onEffectAdded (blended), onEffectUpdated and
    /// onEffectsRemoved, from what changed since the client was told: an
    /// effect that only counted down is not sent again, except at every
    /// 600 ticks left (`LivingEntity.tickEffects`).
    /// `sync_effects` for every player at once: what a command changed
    /// leaves with its feedback (ServerPlayer.onEffectAdded sends at once),
    /// not after the tick's countdown.
    pub fn sync_all_effects(&mut self, players: &impl PlayerProgress) {
        for i in 0..self.guests.len() {
            if self.guests[i].placed {
                self.sync_effects(i, players);
            }
        }
    }
    fn sync_effects(&mut self, i: usize, players: &impl PlayerProgress) {
        let Some(progress) = players.progress_view(self.guests[i].player) else {
            return;
        };
        let effects = progress.effects;
        let g = &self.guests[i];
        if effects.list.is_empty() && g.sent_effects.is_empty() {
            return;
        }
        let now = effects.tick_count;
        let mut sent = Vec::with_capacity(effects.list.len());
        let mut changes = Vec::new();
        for e in &effects.list {
            match g.sent_effects.iter().find(|s| s.id == e.id) {
                None => changes.push((e.clone(), true)),
                Some(s) => {
                    let ticked = now.wrapping_sub(s.tick_count);
                    let expected = if s.duration == -1 {
                        -1
                    } else {
                        s.duration - ticked
                    };
                    let refresh = ticked > 0 && e.duration > 0 && e.duration % 600 == 0;
                    if s.amplifier != e.amplifier
                        || s.flags != PlayerEffects::flags(e)
                        || e.duration != expected
                        || refresh
                    {
                        changes.push((e.clone(), false));
                    } else {
                        sent.push(s.clone());
                    }
                }
            }
        }
        let removed: Vec<&'static str> = g
            .sent_effects
            .iter()
            .filter(|s| effects.get(s.id).is_none())
            .map(|s| s.id)
            .collect();
        for id in removed {
            let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            else {
                continue;
            };
            let g = &self.guests[i];
            g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                id: g.entity_id,
                effect,
            }));
        }
        for (e, added) in changes {
            sent.extend(self.send_effect(i, &e, added, now));
        }
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }

    /// PlayerList.sendPlayerPermissionLevel: the op level as an entity event
    /// (24 + level), sent before the commands that level may use.
    #[sunrise_mod_api_macros::replaceable]
    pub fn send_permission_level(&self, i: usize, players: &dyn PlayerRecords) {
        let g = &self.guests[i];
        g.send(&C::EntityEvent(play::EntityEvent {
            id: g.entity_id,
            event: 24 + permission_of(g, players).min(4) as i8,
        }));
    }

    /// Recompute every guest's level from the operator list and settings.
    pub fn refresh_permissions(&mut self, players: &mut impl PlayerRecords) {
        for i in 0..self.guests.len() {
            let value = self.default_permission(self.guests[i].uuid, &self.guests[i].name);
            let mode = players.mode_parts(self.guests[i].player).expect(NO_RECORD);
            *mode.permission = value;
        }
    }

    /// The key [`Hub::set_mod_commands`] last had: the game compares it
    /// with its server mods' each tick.
    pub fn mod_commands_key(&self) -> Option<u64> {
        self.mod_commands.1
    }
    /// Install server mods' commands; true when the display tree changed.
    /// Gameplay sends the per-player trees after each live recipient's filter.
    pub fn set_mod_commands(&mut self, key: u64, commands: serde_json::Value) -> bool {
        let changed = self.mod_commands.0 != commands;
        self.mod_commands = (commands, Some(key));
        changed
    }

    /// The command tree a player of this permission level gets without listener selections.
    pub fn commands_packet(&self, permission: u8) -> play::Commands {
        self.encode_command_graph(self.command_graph(permission), &[])
    }

    /// The recipient's usable graph before the command-tree hook and wire numbering.
    pub fn command_graph(&self, permission: u8) -> super::commands::CommandGraph {
        self.sync
            .commands
            .as_ref()
            .map_or_else(Default::default, |tree| {
                tree.graph_with_features(
                    permission,
                    !self.config.integrated,
                    &super::commands::with_session_tools(&self.mod_commands.0),
                    &self.sync.features,
                    &self.rule_registry,
                )
            })
    }

    /// Finish the graph using this connection's command argument registry.
    pub fn encode_command_graph(
        &self,
        graph: super::commands::CommandGraph,
        hidden: &[usize],
    ) -> play::Commands {
        graph.packet(&self.sync.builtin, hidden)
    }

    /// ServerGamePacketListenerImpl.teleport: move the client and wait for its confirmation.
    pub fn teleport(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        players: &mut impl PlayerBodies,
    ) {
        // ServerPlayer.teleportTo: resetFlyingTicks.
        {
            let value = 0;
            self.guests
                .update(i, |guest| guest.above_ground_ticks = value);
        }
        self.teleport_relative(i, position, 0, [0.0; 3], players);
    }

    /// `ServerGamePacketListenerImpl.teleport` alone (a refused or too fast
    /// move, a teleport sent again): the flying ticks go on.
    pub(super) fn resend_teleport(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        players: &mut impl PlayerBodies,
    ) {
        self.teleport_relative(i, position, 0, [0.0; 3], players);
    }

    /// `ServerGamePacketListenerImpl.teleport` inside `PlayerList.respawn`: the destination is written on the body
    /// the listener still holds, which is the removed old one, and its acknowledgement is sampled there.
    pub(super) fn respawn_teleport(&mut self, i: usize, players: &mut impl PlayerBodies) {
        let conn = self.guests[i].conn;
        let held = self
            .guests
            .listener_body(conn)
            .filter(|id| self.guests.resolve_body(*id) == BodyResolution::Retained);
        let Some(old) = held else {
            return self.resend_teleport(i, None, players);
        };
        let body = self.body_of(i, players);
        let at = body.body.position();
        let pose = BodyPose {
            position: at,
            previous_position: at,
            yaw: body.yaw,
            pitch: body.pitch,
        };
        self.guests.write_retained_pose(old, |held| *held = pose);
        let baseline = self.guests.retained_pose(old).map(|held| held.position);
        self.send_position_correction_from(i, None, 0, [0.0; 3], 0.0, None, baseline, players);
    }

    /// A teleport to `position` that keeps the player's motion and look
    /// (`Relative.DELTA` and `Relative.ROTATION`: an End gateway's).
    pub fn teleport_keeping_motion(
        &mut self,
        i: usize,
        position: [f64; 3],
        players: &mut impl PlayerBodies,
    ) {
        {
            let value = 0;
            self.guests
                .update(i, |guest| guest.above_ground_ticks = value);
        }
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X_ROT, Y_ROT};
        let relatives = Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_relative(i, Some(position), relatives, [0.0; 3], players);
    }

    /// A command's teleport to `position` (`ServerGamePacketListenerImpl.teleport`
    /// with `TeleportCommand.performTeleport`'s relatives): the motion of a
    /// relative axis is kept (`Relative.DELTA_*`, from `Relative.direction`),
    /// an absolute axis is a zero change.
    pub fn teleport_command(
        &mut self,
        i: usize,
        position: [f64; 3],
        delta: [bool; 3],
        players: &mut impl PlayerBodies,
    ) {
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
        let mut relatives = 0;
        if delta[0] {
            relatives |= DELTA_X;
        }
        if delta[1] {
            relatives |= DELTA_Y;
        }
        if delta[2] {
            relatives |= DELTA_Z;
        }
        self.guests.update(i, |g| {
            g.above_ground_ticks = 0;
            // ServerPlayer.teleport calls resetPosition after the snap. Position
            // itself is the last-good baseline; the first-good baseline follows too.
            g.first_good = position;
        });
        self.teleport_relative(i, Some(position), relatives, [0.0; 3], players);
    }

    /// A rider's own teleport when its vehicle is teleported (`Entity.teleportSameDimension`'s passenger transition): a `delta` axis keeps its motion, `keep_look` the look.
    pub fn teleport_rider(
        &mut self,
        i: usize,
        position: [f64; 3],
        delta: [bool; 3],
        keep_look: bool,
        players: &mut impl PlayerBodies,
    ) {
        {
            let value = 0;
            self.guests
                .update(i, |guest| guest.above_ground_ticks = value);
        }
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, X_ROT, Y_ROT};
        let mut relatives = 0;
        for (flag, bit) in delta.into_iter().zip([DELTA_X, DELTA_Y, DELTA_Z]) {
            if flag {
                relatives |= bit;
            }
        }
        if keep_look {
            relatives |= Y_ROT | X_ROT;
        }
        self.teleport_relative(i, Some(position), relatives, [0.0; 3], players);
    }

    /// `ServerPlayer.teleportRelative(0, dy, 0)`, the body already at `to`: the client keeps its look and motion.
    pub fn teleport_up(
        &mut self,
        i: usize,
        to: [f64; 3],
        dy: f64,
        players: &mut impl PlayerBodies,
    ) {
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X, X_ROT, Y, Y_ROT, Z};
        let all = X | Y | Z | Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_relative(i, Some(to), all, [0.0, dy, 0.0], players);
    }

    /// ServerGamePacketListenerImpl.teleport with `relatives`: the rotation
    /// and motion they name are sent as zero changes, and a position axis it names
    /// as `shift` (no change when `shift` is zero).
    fn teleport_relative(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        relatives: i32,
        shift: [f64; 3],
        players: &mut impl PlayerBodies,
    ) {
        self.send_position_correction(i, position, relatives, shift, 0.0, None, players);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_position_correction(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        relatives: i32,
        shift: [f64; 3],
        yaw_shift: f32,
        travel_velocity: Option<[f64; 3]>,
        players: &mut impl PlayerBodies,
    ) {
        self.send_position_correction_from(
            i,
            position,
            relatives,
            shift,
            yaw_shift,
            travel_velocity,
            None,
            players,
        );
    }

    /// [`Self::send_position_correction`] with the acknowledgement baseline sampled from the body the
    /// listener holds, when that is not the row's own.
    #[allow(clippy::too_many_arguments)]
    fn send_position_correction_from(
        &mut self,
        i: usize,
        position: Option<[f64; 3]>,
        relatives: i32,
        shift: [f64; 3],
        yaw_shift: f32,
        travel_velocity: Option<[f64; 3]>,
        baseline: Option<[f64; 3]>,
        players: &mut impl PlayerBodies,
    ) {
        let ticks = self.ticks;
        let mut body = players.body_parts(self.guests[i].player).expect(NO_RECORD);
        self.guests.update(i, |g| {
            g.teleport_tick = ticks;
            // The body may already sit at the destination; the last reported spot is the chunk it left.
            let [x, _, z] = g.last_reported.0;
            let origin = ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
            g.held_ticket_chunk = Some(g.held_ticket_chunk.unwrap_or(origin)); // teleport has no move
            // Entity.teleportSetPosition clears movementThisTick. The body
            // must not walk or glide along the old path after a teleport.
            g.moves.clear();
            g.pending_move = None;
            g.on_collider = None;
            g.carry_hint = None;
            if let Some(p) = position {
                body.body.set_position(p);
                body.presence.previous_position = p;
            }
            let here = body.body.view().position();
            g.last_reported = (here, [*body.yaw, *body.pitch]);
            g.teleport_counter = (g.teleport_counter + 1) & 0x7FFF_FFFF;
            let id = g.teleport_counter;
            g.awaiting_teleport = Some((id, baseline.unwrap_or(here)));
            g.pending_travel_velocity = travel_velocity;
            use play::relative::{X_ROT, Y_ROT};
            // A relative axis (X, Y, Z: bits 0 to 2) goes as its shift: none for a rotation or
            // motion alone (`follow_passage`), the displacement for a move.
            let at = std::array::from_fn(|k| [here[k], shift[k]][(relatives >> k & 1) as usize]);
            g.send(&C::PlayerPosition(play::PlayerPosition {
                teleport: id,
                position: at,
                delta: travel_velocity.unwrap_or([0.0; 3]),
                yaw: if relatives & Y_ROT != 0 {
                    yaw_shift
                } else {
                    *body.yaw
                },
                pitch: if relatives & X_ROT != 0 {
                    0.0
                } else {
                    *body.pitch
                },
                relatives,
            }));
        });
    }

    /// ClientboundSetDefaultSpawnPositionPacket for the world's respawn data:
    /// the world spawn in `dimension`, its level, wherever the player is.
    pub fn default_spawn(&self, spawn: [f64; 3], angle: [f32; 2], dimension: &str) -> C {
        C::SetDefaultSpawnPosition(play::SetDefaultSpawnPosition {
            pos: play::GlobalPos {
                dimension: dimension.into(),
                pos: [
                    spawn[0].floor() as i32,
                    spawn[1].floor() as i32,
                    spawn[2].floor() as i32,
                ],
            },
            yaw: angle[0],
            pitch: angle[1],
        })
    }

    /// ServerPlayer.initInventoryMenu / sendAllDataToRemote for the inventory menu.
    /// ClientboundPlaceGhostRecipePacket: the clicked display `display` faded
    /// into the guest's menu `container`, whose items were missing.
    pub fn send_ghost_recipe(&mut self, conn: u32, container: i32, display: i32) {
        let Some(display) = self.sync.advancements.ghost_display(display, &self.sync) else {
            return;
        };
        self.send_to(
            conn,
            &C::PlaceGhostRecipe(sunrise_protocol::packets::recipes::PlaceGhostRecipe {
                container,
                display,
            }),
        );
    }
    pub fn send_inventory(&mut self, i: usize, players: &mut impl PlayerRecords) {
        let record = players.view(self.guests[i].player).expect(NO_RECORD);
        let items: Vec<Option<ItemStack>> = (0..46).map(|s| record.menu_slot(s)).collect();
        let state = self.guests.update(i, |g| {
            g.menu_state = (g.menu_state + 1) & 0x7FFF;
            g.menu_state
        });
        self.send_menu_snapshot(i, 0, state, &items, players);
        self.guests.update(i, |g| g.menu_sent = items);
    }

    // ---- entities ------------------------------------------------------

    /// `ParticleTypes.STREAM_CODEC`'s value for `options`: the type's
    /// network id and the data it carries (`state` for the block particles).
    /// None for a particle whose data isn't sent from here (items, trails).
    pub fn particle(
        &self,
        options: &sunrise_level::particle_options::ParticleOptions,
        state: Option<sunrise_world::registry::BlockStateId>,
    ) -> Option<Particle> {
        use sunrise_level::particle_options::ParticleType as T;
        // Custom types use the existing Sunrise-only particle envelope.
        if let Some(name) = &options.mod_particle {
            let bytes = if let Some((value, _)) = &options.typed_particle {
                match mod_api::__private::encode_particle_stream(
                    value,
                    sunrise_protocol::frame::MAX_UNCOMPRESSED,
                ) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        log::warn!("Cannot encode particle {name}: {error}");
                        return None;
                    }
                }
            } else {
                Vec::new()
            };
            return Some(Particle {
                id: sunrise_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(ParticleData::Mod {
                    name: name.to_string(),
                    options: bytes,
                }),
            });
        }
        let name = format!("minecraft:{}", options.ty.name());
        let id = self.registry_id("minecraft:particle_type", &name)?;
        // The options' RGB as an RGB colour (`ARGB.colorFromFloat` without alpha).
        let rgb_int = |c: [f32; 3]| {
            let b = |v: f32| sunrise_core::jmath::round_f32(v.clamp(0.0, 1.0) * 255.0) & 255;
            (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
        };
        let c = options.color;
        let rgb = rgb_int([c[0], c[1], c[2]]);
        let data = match options.ty {
            T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble => {
                Some(ParticleData::State(state?.0 as i32))
            }
            T::Dust => Some(ParticleData::ColorScale(rgb, options.scale)),
            T::DustColorTransition => Some(ParticleData::ColorScale2(
                rgb,
                rgb_int(options.to_color),
                options.scale,
            )),
            T::Effect | T::InstantEffect => Some(ParticleData::ColorPower(rgb, options.scale)),
            T::EntityEffect | T::TintedLeaves | T::Flash => Some(ParticleData::Color(
                (sunrise_core::jmath::round_f32(c[3].clamp(0.0, 1.0) * 255.0) << 24) | rgb,
            )),
            T::DragonBreath | T::SculkCharge => Some(ParticleData::Scalar(options.scale)),
            T::Shriek => Some(ParticleData::Delay(options.scale as i32)),
            T::Geyser | T::GeyserPlume => Some(ParticleData::Geyser(options.geyser?.0)),
            T::GeyserBase | T::GeyserPoof => {
                let (water_blocks, burst_impulse_base) = options.geyser?;
                Some(ParticleData::GeyserBase(water_blocks, burst_impulse_base))
            }
            T::Vibration => {
                use mod_api::PositionSource;
                use sunrise_protocol::entity_data::PositionSource as NetworkPositionSource;
                let (source, _, ticks) = options.vibration.as_ref()?;
                let source = match source {
                    PositionSource::Block(pos) => NetworkPositionSource::Block(*pos),
                    PositionSource::Entity { id, y_offset } => NetworkPositionSource::Entity {
                        id: *id,
                        y_offset: *y_offset,
                    },
                    _ => return None,
                };
                Some(ParticleData::Vibration {
                    source,
                    ticks: *ticks,
                })
            }
            T::Item | T::Trail => return item_particles::encode(self, id, options),
            _ => None,
        };
        Some(Particle { id, data })
    }

    /// `ParticleTypes.STREAM_CODEC`'s value for a portable [`crate::lan::server_effects::ServerParticle`].
    pub fn server_particle(
        &self,
        p: &crate::lan::server_effects::ServerParticle,
    ) -> Option<Particle> {
        use crate::lan::server_effects::ServerParticleData as D;
        use sunrise_world::particle_type::ParticleType as T;
        // Custom types use the existing Sunrise-only particle envelope (`Particle::sunrise_only`).
        if let D::Mod { name, options } = &p.data {
            return Some(Particle {
                id: sunrise_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(ParticleData::Mod {
                    name: name.clone(),
                    options: options.clone(),
                }),
            });
        }
        let name = format!("minecraft:{}", p.ty.name());
        let id = self.registry_id("minecraft:particle_type", &name)?;
        let rgb_int = |c: [f32; 3]| {
            let b = |v: f32| sunrise_core::jmath::round_f32(v.clamp(0.0, 1.0) * 255.0) & 255;
            (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
        };
        let argb_int = |c: [f32; 4]| {
            let rgb = rgb_int([c[0], c[1], c[2]]);
            (sunrise_core::jmath::round_f32(c[3].clamp(0.0, 1.0) * 255.0) << 24) | rgb
        };
        let data = match (p.ty, &p.data) {
            (
                T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble,
                D::Block(state),
            ) => Some(ParticleData::State(state.0 as i32)),
            (T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble, _) => {
                return None;
            }
            (T::Dust, D::ColorScale { rgb, scale }) => {
                Some(ParticleData::ColorScale(rgb_int(*rgb), *scale))
            }
            (T::Dust, D::None) => Some(ParticleData::ColorScale(rgb_int([1.0; 3]), 1.0)),
            (T::Dust, _) => return None,
            (T::DustColorTransition, D::ColorScale2 { from, to, scale }) => Some(
                ParticleData::ColorScale2(rgb_int(*from), rgb_int(*to), *scale),
            ),
            (T::DustColorTransition, D::None) => Some(ParticleData::ColorScale2(
                rgb_int([1.0; 3]),
                rgb_int([1.0, 0.0, 0.0]),
                1.0,
            )),
            (T::DustColorTransition, _) => return None,
            (T::Effect | T::InstantEffect, D::ColorPower { rgb, power }) => {
                Some(ParticleData::ColorPower(rgb_int(*rgb), *power))
            }
            (T::Effect | T::InstantEffect, D::None) => {
                Some(ParticleData::ColorPower(rgb_int([1.0; 3]), 1.0))
            }
            (T::Effect | T::InstantEffect, _) => return None,
            (T::EntityEffect | T::TintedLeaves | T::Flash, D::ColorRgba(c)) => {
                Some(ParticleData::Color(argb_int(*c)))
            }
            (T::EntityEffect | T::TintedLeaves | T::Flash, D::None) => {
                Some(ParticleData::Color(argb_int([1.0; 4])))
            }
            (T::EntityEffect | T::TintedLeaves | T::Flash, _) => return None,
            (T::DragonBreath | T::SculkCharge, D::Scalar(v)) => Some(ParticleData::Scalar(*v)),
            (T::DragonBreath | T::SculkCharge, D::None) => Some(ParticleData::Scalar(1.0)),
            (T::DragonBreath | T::SculkCharge, _) => return None,
            (T::Shriek, D::Delay(d)) => Some(ParticleData::Delay(*d)),
            (T::Shriek, D::None) => Some(ParticleData::Delay(1)),
            (T::Shriek, _) => return None,
            (T::Geyser | T::GeyserPlume, D::Geyser(water_blocks))
            | (T::Geyser | T::GeyserPlume, D::GeyserBase { water_blocks, .. }) => {
                Some(ParticleData::Geyser(*water_blocks))
            }
            (T::Geyser | T::GeyserPlume, _) => return None,
            (
                T::GeyserBase | T::GeyserPoof,
                D::GeyserBase {
                    water_blocks,
                    burst_impulse_base,
                },
            ) => Some(ParticleData::GeyserBase(*water_blocks, *burst_impulse_base)),
            (T::GeyserBase | T::GeyserPoof, _) => return None,
            (T::Vibration, D::Vibration { source, ticks }) => {
                use mod_api::PositionSource;
                use sunrise_protocol::entity_data::PositionSource as NetworkPositionSource;
                let source = match source {
                    PositionSource::Block(pos) => NetworkPositionSource::Block(*pos),
                    PositionSource::Entity { id, y_offset } => NetworkPositionSource::Entity {
                        id: *id,
                        y_offset: *y_offset,
                    },
                    _ => return None,
                };
                Some(ParticleData::Vibration {
                    source,
                    ticks: *ticks,
                })
            }
            (T::Vibration, _) => return None,
            (T::Item, D::Item(stack)) => return item_particles::encode_stack(self, id, stack),
            (T::Item, _) => return None,
            (
                T::Trail,
                D::Trail {
                    target,
                    color,
                    duration,
                },
            ) => Some(ParticleData::Trail(*target, *color as i32, *duration)),
            (T::Trail, _) => return None,
            (_, _) => None,
        };
        Some(Particle { id, data })
    }

    /// `LivingEntity.updateSynchronizedMobEffectParticles`: DATA_EFFECT_PARTICLES
    /// (10) and DATA_EFFECT_AMBIENCE_ID (11) for an entity with `effects`.
    /// Nothing for an entity without effects (`removeEffectParticles`).
    pub fn effect_meta(
        &self,
        effects: impl IntoIterator<Item = crate::effects::ShownEffect>,
    ) -> Vec<(u8, i32, Value)> {
        let mut effects = effects.into_iter().peekable();
        if effects.peek().is_none() {
            return Vec::new();
        }
        let (particles, ambient) = crate::effects::effect_particles(effects);
        self.particle_meta(&particles, ambient)
    }

    /// The synchronized registry tables, available to helper threads.
    pub fn sync_data(&self) -> &SyncData {
        &self.sync
    }

    /// DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID for `particles` and
    /// `ambient`, each left out at its default.
    pub fn particle_meta(
        &self,
        particles: &[sunrise_level::particle_options::ParticleOptions],
        ambient: bool,
    ) -> Vec<(u8, i32, Value)> {
        let particles: Vec<_> = (particles.iter())
            .filter_map(|p| self.particle(p, None))
            .collect();
        use crate::store::classes_generated::LivingEntityC as Living;
        let mut meta = Vec::new();
        if !particles.is_empty() {
            let slot = Living::DATA_EFFECT_PARTICLES;
            let value = Value::Particles(particles.into());
            meta.push((slot.index(), slot.serializer(), value));
        }
        if ambient {
            let slot = Living::DATA_EFFECT_AMBIENCE_ID;
            meta.push((slot.index(), slot.serializer(), Value::Bool(true)));
        }
        meta
    }

    /// A player's DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID: vanilla's,
    /// or while a native mod listens to `effect_particle_modification`
    /// (`modified`) what the mods made of them. The game asks the mods when
    /// the effects change; until it has, the last answer goes out (nothing
    /// before the first), as vanilla's synched data keeps its last value.
    pub fn player_effect_meta(
        &self,
        _g: &Guest,
        progress: ProgressPartsRef<'_>,
        modified: bool,
    ) -> Vec<(u8, i32, Value)> {
        if modified {
            (progress.data.modified_effect_particles.as_ref())
                .map(|m| m.meta.clone())
                .unwrap_or_default()
        } else {
            self.effect_meta(progress.effects.list.iter().map(EffectInstance::shown))
        }
    }

    /// The entity ids whose dirty synced data `lvl`'s tracker drained, once for the caller to clear at rest.
    pub fn take_drained_dirty(&mut self, lvl: HubLevelId) -> Vec<i32> {
        self.levels[lvl].entities.take_drained_dirty()
    }

    /// Each guest's current player body with its entity id, then the host's (`console_rider`): the riders a `RidingWire` names.
    pub fn fill_rider_wires(
        &self,
        players: &impl PlayerBodies,
        out: &mut Vec<(super::player_record::PlayerBody, i32)>,
    ) {
        out.clear();
        for g in self.guests.iter() {
            if let Some(body) = players.current_player_body(g.player) {
                out.push((body, g.entity_id));
            }
        }
        out.extend(self.console_rider);
    }

    pub(in crate::lan) fn remove_viewer_from_all_k9(
        &mut self,
        conn: super::track::ConnIncarnation,
        retire_entity_id: Option<u32>,
    ) {
        let entry = (conn, retire_entity_id);
        for row in self.levels.rows_mut() {
            if !row.pending_k9_removals.contains(&entry) {
                row.pending_k9_removals.push(entry);
            }
        }
    }

    pub(in crate::lan) fn drain_retired_k9(&mut self, order: &mut TrackOrder<PlayerBody>) {
        for id in order.drain_retired() {
            self.equipment_sent.remove(&id);
        }
    }

    pub(in crate::lan) fn apply_pending_k9_removals(
        &mut self,
        lvl: HubLevelId,
        order: &mut super::track::TrackOrder<super::player_record::PlayerBody>,
        rest: &super::track::LevelAtRest,
    ) {
        let pending = std::mem::take(&mut self.levels[lvl].pending_k9_removals);
        if !pending.is_empty() {
            let mut ids = std::mem::take(&mut self.track_gone);
            let mut drop_stream = Vec::new();
            let level = &mut self.levels[lvl].entities;
            for (conn, retire_entity_id) in pending {
                ids.clear();
                for (id, tracked) in order.iter() {
                    if tracked.seen_by().contains(conn) {
                        ids.push(id);
                    }
                }
                drop_stream.clear();
                let mut view = super::track::TrackingView::at_rest(order, rest, &mut drop_stream);
                // ORDER-FREE: a Vec filled in tracker order above
                for &id in &ids {
                    view.remove_viewer(id, conn);
                }
                if let Some(eid) = retire_entity_id {
                    level.retire_k9(&mut view, eid);
                }
            }
            self.track_gone = ids;
        }
        self.drain_retired_k9(order);
    }

    /// Flushes queued K9 viewer removals and entity retirements into `store`'s tracker at rest.
    pub fn flush_pending_k9_removals(
        &mut self,
        lvl: HubLevelId,
        store: &mut crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
        rest: &super::track::LevelAtRest,
    ) {
        self.levels[lvl].store_backed = true;
        let (order, _) = store.split_tracker_at_rest(rest);
        self.apply_pending_k9_removals(lvl, order, rest);
    }

    /// Marks `level` as backed by an `EntityStore` at registration so it never falls back to a standalone order.
    pub fn mark_store_backed(&mut self, level: HubLevelId) {
        self.levels[level].store_backed = true;
    }

    /// `ChunkMap.tick`'s K9 pass over `lvl`'s store-backed tracker: guest rows from the hub, entity rows from `pass.world`.
    pub fn track_store_level(
        &mut self,
        lvl: HubLevelId,
        pass: StorePass<'_, '_>,
        phase: TrackPhase,
        chunks: &sunrise_level::chunk_map::ChunkMap,
        entity_attachments: Option<
            &crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
        >,
        players: &mut impl PlayerProgress,
    ) {
        self.levels[lvl].store_backed = true;
        let StorePass {
            order,
            stream,
            rest,
            world,
        } = pass;
        self.run_k9_level_tracking(
            lvl,
            order,
            stream,
            rest,
            phase,
            Some(chunks),
            Some(HubWorld::Store(world)),
            None,
            entity_attachments,
            players,
        );
    }

    /// `ChunkMap.tick`'s K9 pass for a standalone `lvl`: `present` lists `source`'s live rows in admission order.
    pub fn track_level_entities(
        &mut self,
        lvl: HubLevelId,
        phase: TrackPhase,
        present: &[RowKey],
        source: &mut impl TrackSource,
        entity_attachments: Option<
            &crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
        >,
        players: &mut impl PlayerProgress,
    ) {
        self.track_standalone(
            lvl,
            phase,
            Some((present, source)),
            entity_attachments,
            players,
        );
    }

    /// Moves `lvl`'s entities retired on entering an inaccessible section onto `out` (`addEntity` admits them again once it is accessible).
    pub fn take_inaccessible_entities(
        &mut self,
        lvl: HubLevelId,
        out: &mut Vec<(crate::store::key::EntityKey, u32)>,
    ) {
        self.levels[lvl].entities.take_inaccessible(out);
    }

    /// [`Self::track_level_entities`] for a standalone level whose only rows are its guests.
    pub(in crate::lan) fn track_level_guests(
        &mut self,
        lvl: HubLevelId,
        phase: TrackPhase,
        entity_attachments: Option<
            &crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
        >,
        players: &mut impl PlayerProgress,
    ) {
        self.track_standalone(lvl, phase, None, entity_attachments, players);
    }

    /// A store-backed level reached a K9 call without its store pass: an invariant failure that leaves its dirt unspent.
    pub(in crate::lan) fn missing_store_pass(&self, lvl: HubLevelId) {
        log::error!(
            "K9 call on store-backed level {} without its store pass; nothing sent",
            self.row(lvl).key.id()
        );
    }

    fn track_standalone(
        &mut self,
        lvl: HubLevelId,
        phase: TrackPhase,
        world: Option<(&[RowKey], &mut dyn TrackSource)>,
        entity_attachments: Option<
            &crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
        >,
        players: &mut impl PlayerProgress,
    ) {
        if self.levels[lvl].is_store_backed() {
            self.missing_store_pass(lvl);
            return;
        }
        let mut order = std::mem::take(&mut self.levels[lvl].standalone_order);
        let mut stream = std::mem::take(&mut self.levels[lvl].standalone_stream);
        let rest = LevelAtRest::assert_at_rest(0).expect("hub level tracker at rest");
        let (present, world) = match world {
            Some((present, source)) => (Some(present), Some(HubWorld::Standalone(source))),
            None => (None, None),
        };
        self.run_k9_level_tracking(
            lvl,
            &mut order,
            &mut stream,
            &rest,
            phase,
            None,
            world,
            present,
            entity_attachments,
            players,
        );
        self.levels[lvl].standalone_order = order;
        self.levels[lvl].standalone_stream = stream;
    }

    /// The placed guests of `lvl` as this call's player rows.
    fn fill_guest_tracks(
        &self,
        lvl: HubLevelId,
        players: &impl PlayerBodies,
        out: &mut Vec<GuestTrack>,
    ) {
        out.clear();
        for (i, g) in self.guests.iter().enumerate() {
            if self.here(lvl, g)
                && let Some(body) = players.current_player_body(g.player)
                && g.body_present(self.body_of(i, players))
            {
                out.push(GuestTrack {
                    guest: i,
                    id: g.entity_id as u32,
                    body,
                    uuid: g.uuid,
                    hidden: self.hidden.get(&g.uuid).copied(),
                    attributes_ready: self.player_attributes_ready.contains(&body),
                    drained: false,
                    consumed_base: 0,
                    consumed_header: 0,
                    attributes_drained: false,
                    acked: SyncBits::EMPTY,
                });
            }
        }
    }

    /// Hands what the call's player drains and acks consumed to the guests' records (and the store's copy), after its borrows end.
    fn settle_guest_tracks(
        &mut self,
        tracks: &[GuestTrack],
        mut store: Option<&mut StoreTrackIo<'_>>,
        players: &mut impl PlayerBodies,
    ) {
        for g in tracks {
            if g.consumed_header & MODEL_CUSTOMISATION_HEADER_BIT != 0 {
                self.guests.update(g.guest, |guest| {
                    guest.sent_model_customisation = guest.info.model_customisation;
                });
            }
            let consumed = g.consumed_base != 0 || g.consumed_header != 0;
            if !consumed && !g.attributes_drained && g.acked.is_empty() {
                continue;
            }
            if let Some(mut parts) = players.body_parts(g.body.key)
                && parts.body.current_guard() == Some(g.body.guard)
            {
                if consumed && let Some(entity) = parts.body.entity_mut() {
                    entity.base.synced_mut().dirty &= !g.consumed_base;
                    entity.synced.header.dirty &= !g.consumed_header;
                }
                if let Some(motion) = parts.body.motion_mut() {
                    if g.attributes_drained {
                        motion.attributes.sync_mut().clear();
                    }
                    if !g.acked.is_empty() {
                        motion.ack_sync(g.acked);
                    }
                }
            }
            if consumed && let Some(io) = store.as_deref_mut() {
                io.clear_player_dirty_slots(g.body, g.consumed_base, g.consumed_header);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_k9_level_tracking(
        &mut self,
        lvl: HubLevelId,
        order: &mut TrackOrder<PlayerBody>,
        stream: &mut Vec<TrackOutput>,
        rest: &LevelAtRest,
        phase: TrackPhase,
        chunks: Option<&sunrise_level::chunk_map::ChunkMap>,
        mut world: Option<HubWorld<'_, '_>>,
        present_world: Option<&[RowKey]>,
        entity_attachments: Option<
            &crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
        >,
        players: &mut impl PlayerProgress,
    ) {
        let prepare_span = crate::spans::guard("lan_track_prepare");
        self.sync_level_guest_live_metadata(lvl, players);
        let mut riders = std::mem::take(&mut self.track_riders);
        self.fill_rider_wires(&*players, &mut riders);
        self.apply_pending_k9_removals(lvl, order, rest);
        let dimension = self.row(lvl).key.id();
        let mut tracks = std::mem::take(&mut self.track_guests);
        self.fill_guest_tracks(lvl, &*players, &mut tracks);
        let mut present = std::mem::take(&mut self.track_present);
        present.clear();
        let mut gone = std::mem::take(&mut self.track_gone);
        gone.clear();
        let store_owns_entities = matches!(world, Some(HubWorld::Store(_)));
        {
            let mut no_world = NoWorld(&self.riding);
            let mut source = HubSource {
                world: (world.as_mut())
                    .map_or(HubWorld::Standalone(&mut no_world), HubWorld::reborrow),
                players: &*players,
                guests: &mut tracks,
                riders: &riders,
                stacks: StackEncoder {
                    sync: &self.sync,
                    ids: &self.item_ids,
                    items: &self.encoder.items,
                },
            };
            let level = &mut self.levels[lvl].entities;
            let (types, sync, equipment_sent, player_attributes_ready) = (
                &mut self.entity_types,
                &self.sync,
                &mut self.equipment_sent,
                &mut self.player_attributes_ready,
            );
            let mut view = super::track::TrackingView::at_rest(order, rest, stream);
            for t in 0..source.guests.len() {
                let GuestTrack {
                    guest, id, body, ..
                } = source.guests[t];
                let key = TrackKey::Player(super::track::PlayerTrack { id, body });
                let delivery =
                    super::track::Delivery::TrackersAndSelf(self.guests[guest].incarnation());
                match view.order().match_player(id, &body) {
                    super::track::RowMatch::Exact => {}
                    super::track::RowMatch::Replaced => {
                        if let Some(TrackKey::Player(old_player)) =
                            view.order().get(id).map(|row| row.key)
                        {
                            player_attributes_ready.remove(&old_player.body);
                        }
                        level.retire_k9(&mut view, id);
                        equipment_sent.remove(&id);
                        level.admit_k9(
                            &mut view,
                            key,
                            delivery,
                            &mut source,
                            super::track::Audience::new(),
                            0,
                            |kind, custom| entity_type(types, sync, kind, custom),
                        );
                    }
                    super::track::RowMatch::Gone => {
                        level.admit_k9(
                            &mut view,
                            key,
                            delivery,
                            &mut source,
                            super::track::Audience::new(),
                            0,
                            |kind, custom| entity_type(types, sync, kind, custom),
                        );
                    }
                }
                if view.order().contains(id) {
                    present.insert(id);
                }
            }
            for &key in present_world.unwrap_or_default() {
                let id = key.id();
                if !view.order().contains(id) {
                    level.admit_k9(
                        &mut view,
                        key,
                        super::track::Delivery::Trackers,
                        &mut source,
                        super::track::Audience::new(),
                        0,
                        |kind, custom| entity_type(types, sync, kind, custom),
                    );
                }
                if view.order().contains(id) {
                    present.insert(id);
                }
            }
            for (id, row) in view.order().iter() {
                let owned = store_owns_entities && matches!(row.key, TrackKey::Entity(_));
                if !owned && !present.contains(&id) {
                    gone.push(id);
                }
            }
            for &id in &gone {
                level.retire_k9(&mut view, id);
                equipment_sent.remove(&id);
            }
        }
        self.track_present = present;
        self.track_gone = gone;
        self.drain_retired_k9(order);
        let mut outs = std::mem::take(&mut self.entity_out);
        let mut views = self.view_outs(lvl);
        let here = |g: &Guest| g.watches_level(dimension);
        let mut viewer_meta = std::mem::take(&mut self.track_viewer_conns);
        self.fill_level_viewers(dimension, !views.is_empty(), &mut viewer_meta, &mut outs);
        let (mut viewers, player_attachments) = self.guests.tracking_viewers_and_views(
            here,
            outs.iter_mut(),
            true,
            self.sync_attachments,
            (dimension, &mut views),
            &*players,
        );
        debug_assert_eq!(viewer_meta.len(), viewers.len());
        let attachment_lookup =
            |holder: Holder| attachments_of(holder, &player_attachments, entity_attachments);
        let attachments: Option<&crate::lan::entity::InitialAttachmentLookup<'_>> =
            self.sync_attachments.then_some(&attachment_lookup);
        {
            let mut no_world = NoWorld(&self.riding);
            let mut source = HubSource {
                world: (world.as_mut())
                    .map_or(HubWorld::Standalone(&mut no_world), HubWorld::reborrow),
                players: &*players,
                guests: &mut tracks,
                riders: &riders,
                stacks: StackEncoder {
                    sync: &self.sync,
                    ids: &self.item_ids,
                    items: &self.encoder.items,
                },
            };
            let level = &mut self.levels[lvl].entities;
            level.range_percent = Some(self.entity_range_percent);
            drop(prepare_span);
            level.run_k9_pass(
                order,
                stream,
                rest,
                &mut source,
                phase,
                chunks,
                &self.attachment_codec_context,
                &mut viewers,
                &viewer_meta,
                attachments,
            );
        }
        drop(viewers);
        drop(player_attachments);
        self.track_riders = riders;
        self.track_viewer_conns = viewer_meta;
        let send_span = crate::spans::guard("lan_track_send");
        self.send_level_outputs(lvl, &mut outs, views);
        self.entity_out = outs;
        drop(send_span);
        let store = match &mut world {
            Some(HubWorld::Store(world)) => Some(world.store_io()),
            _ => None,
        };
        self.settle_guest_tracks(&tracks, store, players);
        self.track_guests = tracks;
        self.drain_retired_k9(order);
    }

    /// Whether any guest watches `level` from inside it: the uncapped viewers an add point pairs at once (remote views start arrivals in their visibility pass).
    pub fn level_has_watchers(&self, level: HubLevelId) -> bool {
        let dimension = self.row(level).key.id();
        self.guests.iter().any(|g| g.watches_level(dimension))
    }

    /// The viewers of `dimension`'s tracker in guest order (its guests, and its remote viewers when `viewing`), and one empty output per guest in it.
    fn fill_level_viewers(
        &self,
        dimension: &'static str,
        viewing: bool,
        meta: &mut Vec<(super::track::ConnIncarnation, super::track::ViewerCaps)>,
        outs: &mut Vec<Vec<super::Body>>,
    ) {
        meta.clear();
        let mut here = 0;
        for g in self.guests.iter() {
            let local = g.watches_level(dimension);
            here += usize::from(local);
            if local || (viewing && super::viewed_levels::entities::tracks_view(g, dimension)) {
                meta.push((
                    g.incarnation(),
                    super::track::ViewerCaps {
                        sunrise_mod_particles: g.is_sunrise(),
                    },
                ));
            }
        }
        outs.resize_with(here, Vec::new);
    }

    /// Sends one ordered delivery of `lvl`'s tracker stream: `outs` to its guests (held removals and cut trackers as the pass does), `views` to its remote viewers.
    fn send_level_outputs(
        &mut self,
        lvl: HubLevelId,
        outs: &mut [Vec<super::Body>],
        views: Vec<Vec<super::Body>>,
    ) {
        let dimension = self.row(lvl).key.id();
        let hold = tracking_pass::tracking_listened();
        let mut rows = outs.iter_mut();
        for i in 0..self.guests.len() {
            if !self.guests[i].watches_level(dimension) {
                continue;
            }
            let out = rows.next().expect("one output per visible guest");
            if hold && self.guests[i].tracker.cut() {
                self.guests.update(i, |g| {
                    take_tracking(
                        g,
                        &mut self.native_tracking,
                        &mut self.attachment_snapshots,
                        self.sync_attachments,
                        Some(std::mem::take(out)),
                    );
                });
                continue;
            }
            let g = &self.guests[i];
            self.hold_sound_removals(g.conn, out);
            g.sender.send_tracking_bodies(out);
        }
        self.send_view_entities(lvl, views);
    }

    /// ServerPlayer.stopSleepInBed: the wake-up animation goes to those around, then the wake-up fade (100) starts.
    pub fn wake(
        &mut self,
        level: HubLevelId,
        i: usize,
        wake_immediately: bool,
        players: &mut impl PlayerBodies,
    ) {
        let position = self.body_of(i, players).body.position();
        let mode = players.mode_parts(self.guests[i].player).expect(NO_RECORD);
        let Some(head) = mode.sleeping.take() else {
            return;
        };
        *mode.woke_from = Some(head);
        *mode.sleep_timer = if wake_immediately { 0 } else { 100 };
        let id = self.guests[i].entity_id;
        // ClientboundAnimatePacket.WAKE_UP.
        self.broadcast_near(
            level,
            position,
            128.0,
            &C::Animate(play::Animate { id, action: 0 }),
            None,
            &*players,
        );
    }

    // ---- per-player state ------------------------------------------------

    /// Updates the live synced metadata slots of every guest in `level`, before the level's tracker pass reads them.
    pub fn sync_level_guest_live_metadata(
        &mut self,
        level: HubLevelId,
        players: &mut impl PlayerProgress,
    ) {
        for i in 0..self.guests.len() {
            let player = self.guests[i].player;
            if self.here(level, &self.guests[i])
                && let Some(body) = players.current_player_body(player)
            {
                self.sync_guest_live_metadata(i, body, players);
            }
        }
    }

    /// Updates a guest's `PlayerEntity` live synced metadata slots from current body and client info.
    fn sync_guest_live_metadata(
        &mut self,
        i: usize,
        expected: super::player_record::PlayerBody,
        players: &mut impl PlayerProgress,
    ) {
        let Some((_, mut body, progress, mode)) = players.all(expected.key) else {
            return;
        };
        if body.body.current_guard() != Some(expected.guard) {
            return;
        }
        let progress = progress.as_ref();
        let effect_meta = self.player_effect_meta(
            &self.guests[i],
            progress,
            mod_api::__private::listened(mod_api::HookId::EffectParticleModification),
        );
        let no_particles = Particles::new();
        let (particles, ambient) = effect_slots(&effect_meta);
        let input = {
            let (view, mode) = (body.view(), mode.view());
            let flags = guest_body(view, mode, progress);
            let g = &self.guests[i];
            super::player_body::LivePlayerSyncedInput {
                sneaking: view.presence.sneaking,
                invisible: flags.invisible,
                glowing: flags.glowing,
                pose: g.pose(view, mode),
                living_flags: view.presence.living_flags,
                effect_particles: particles.unwrap_or(&no_particles),
                ambient,
                stuck: view.presence.stuck,
                sleeping: mode.sleeping,
                main_hand: g.info.main_hand,
                skin_parts: g.info.model_customisation,
                score: progress.score,
                shoulders: view.presence.shoulders,
            }
        };
        if let Some(entity) = body.body.entity_mut() {
            entity.sync_live_metadata(&input);
        }
    }

    /// ServerPlayer.doTick: health, food, experience and the inventory menu.
    fn sync_player_state(&mut self, i: usize, players: &mut impl PlayerProgress) {
        let first_tick = self.guests[i].sent_health.is_none();
        let player_key = self.guests[i].player;
        let after_first_batch = {
            let g = &self.guests[i];
            g.unacknowledged > 0 || g.max_unacknowledged > 1
        };
        let (_, body, progress, _) = players.all(player_key).expect(NO_RECORD);
        let current_body =
            body.body
                .current_guard()
                .map(|guard| super::player_record::PlayerBody {
                    key: player_key,
                    guard,
                });
        let progress = progress.as_ref();
        // The first tick's attribute instances wait for the first chunk batch (#5560).
        if let Some(player_body) = current_body
            && !first_tick
            && after_first_batch
            && body.body.motion().is_some()
        {
            self.player_attributes_ready.insert(player_body);
        }
        let view = body.view();
        let (hp, food, saturation) = (view.body.health(), view.body.food(), view.body.saturation());
        // Sent when the health or the food level changes, or the saturation reaches or leaves zero.
        let health = (hp, food, saturation == 0.0);
        let xp = (
            progress.experience.progress,
            progress.experience.level,
            progress.experience.total,
        );
        self.guests.update(i, |g| {
            if g.sent_health != Some(health) {
                g.send(&C::SetHealth(play::SetHealth {
                    health: hp,
                    food,
                    saturation,
                }));
                g.sent_health = Some(health);
            }
            let bits = g.info.model_customisation;
            if bits != g.sent_model_customisation {
                g.sent_model_customisation = bits;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(16, serializer::BYTE, Value::Byte(bits as i8))],
                }));
            }
        });
        if self.guests[i].sent_xp != Some(xp) {
            self.guests.update(i, |g| {
                g.send(&C::SetExperience(play::SetExperience {
                    progress: xp.0,
                    level: xp.1,
                    total: xp.2,
                }));
                g.sent_xp = Some(xp);
            });
        }
        // AbstractContainerMenu.broadcastChanges for the inventory menu.
        let mut changes = Vec::new();
        let record = players.view(self.guests[i].player).expect(NO_RECORD);
        for slot in 0..46 {
            let now = record.menu_slot(slot);
            if now != self.guests[i].menu_sent[slot] {
                changes.push((slot, now));
            }
        }
        for (slot, now) in changes {
            let net = self.stack(&now);
            self.guests.update(i, |g| {
                g.menu_state = (g.menu_state + 1) & 0x7FFF;
                g.send(&C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 0,
                    state: g.menu_state,
                    slot: slot as i16,
                    item: net,
                }));
                g.menu_sent[slot] = now;
            });
        }
        // Hub-owned open menus broadcast their cursor after their own slots.
        // Menus owned by Game also use the guest's cursor, so cover them here.
        if self.guests[i].menu.is_none() {
            self.sync_carried(i, None, players);
        }
    }

    /// `ServerRecipeBook.sendInitialRecipeBook`: each book's open and
    /// filtering flags, then every known recipe.
    fn send_initial_recipe_book(&self, i: usize, players: &impl PlayerProgress) {
        let g = &self.guests[i];
        let book = &self.progress_of(i, players).data.recipe_book;
        for packet in initial_recipe_book_packets(&self.sync, book) {
            g.send(&packet);
        }
    }

    /// `PlayerList.reloadResources` (`/reload`): every player's advancements
    /// reload against the new data, then everyone gets the tags, and each
    /// player the recipes and their recipe book again.
    pub fn reload_resources(
        &mut self,
        sync: Arc<SyncData>,
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
    ) {
        if let Err(refused) = self.replace_sync(sync.clone()) {
            log::error!("reload kept the negotiated world clock ids: {refused:?}");
        }
        *self
            .default_mob_variants
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (
            Arc::clone(&self.sync),
            DefaultMobVariants::resolve(&self.sync),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        for i in 0..self.guests.len() {
            // PlayerAdvancements.reload: isFirstPacket again, the progress
            // read against the new tree; a player whose advancements were
            // never loaded does that on their first tick.
            let Some(state) = owners.state(&self.guests, i) else {
                continue;
            };
            if !state.disk_loaded {
                continue;
            }
            state.changed.clear();
            if self.mods_loaded {
                sync.advancements.prune_progress(state.progress);
                let grants = sync.advancements.tick_candidates(state.progress);
                let g = &self.guests[i];
                self.native_advancement_grants.push(TickGrants {
                    conn: g.conn,
                    player: g.uuid,
                    entity_id: g.entity_id,
                    name: g.name.clone(),
                    now_millis: now,
                    first_tick: false,
                    grants,
                    sync: sync.clone(),
                });
            } else {
                let mut granted = Vec::new();
                if let Some(add) =
                    sync.advancements
                        .reload(&sync, now, state.progress, state.book, &mut granted)
                {
                    self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
                }
            }
            self.guests.update(i, |g| g.advancements_visible.clear());
        }
        if self.mods_loaded {
            self.native_reload_pending = true;
            return;
        }
        self.finish_reload_resources(owners);
    }

    /// Finish a reload only after its tick grants and their hooks have run.
    pub fn finish_reload_resources(
        &mut self,
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
    ) {
        self.native_reload_pending = false;
        let sync = self.sync.clone();
        // broadcastAll(ClientboundUpdateTagsPacket), then synced data maps for negotiated peers.
        for guest in self.online_players() {
            guest.send(&C::UpdateTags(sync.tags_for_brand(&guest.brand)));
            crate::data_map_net::sync_connection(&guest.sender);
        }
        // For each player: ClientboundUpdateRecipesPacket, then sendInitialRecipeBook.
        for i in 0..self.guests.len() {
            if !self.guests[i].placed {
                continue;
            }
            self.guests[i].send(&raw(ids::UPDATE_RECIPES, sync.recipes.clone()));
            if self.guests[i].brand == "sunrise" {
                super::recipes::send_content(&self.guests[i]);
            }
            if let Some(state) = owners.state(&self.guests, i) {
                let packets = initial_recipe_book_packets(&sync, state.book);
                for packet in packets {
                    self.guests[i].send(&packet);
                }
            }
        }
    }

    fn advancement_task_guest(&self, task: &TickGrants) -> Option<usize> {
        if !Arc::ptr_eq(&self.sync, &task.sync) {
            return None;
        }
        self.guests.iter().position(|g| {
            g.conn == task.conn && g.uuid == task.player && g.entity_id == task.entity_id
        })
    }

    /// The task's player's progress, from the same owner used for its mutation.
    pub fn advancement_task_progress<R>(
        &mut self,
        task: &TickGrants,
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
        read: impl FnOnce(&crate::advancements::Progress) -> R,
    ) -> Option<R> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&self.guests, i)?;
        Some(read(state.progress))
    }

    /// Grant one queued criterion. The caller fires its hook before `reward_native_tick`.
    pub fn grant_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
    ) -> Option<bool> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&self.guests, i)?;
        task.sync
            .advancements
            .grant_tick(state.progress, grant, task.now_millis)
    }

    /// Apply a completion's rewards after the hook, using the live progress.
    pub fn reward_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        was_done: bool,
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
    ) {
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&self.guests, i) else {
            return;
        };
        if let Some(add) = task.sync.advancements.reward_tick(
            &task.sync,
            state.progress,
            state.book,
            grant,
            was_done,
        ) {
            self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
        }
    }

    /// Send the first advancement snapshot after all its grants and hooks.
    pub fn finish_native_first_tick(
        &mut self,
        task: &TickGrants,
        fresh: &[super::advancements::CriterionGrant],
        owners: &mut AdvancementOwners<'_, impl PlayerProgress>,
    ) {
        if !task.first_tick {
            return;
        }
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&self.guests, i) else {
            return;
        };
        let mut unlocked = std::mem::take(state.unlocked);
        unlocked.retain(|id| state.book.knows(id));
        let add = task.sync.advancements.recipes_added(&unlocked, &task.sync);
        let (update, visible) = task.sync.advancements.first_snapshot(
            &task.sync,
            state.progress,
            fresh,
            task.now_millis,
        );
        state.changed.clear();
        self.guests.update(i, |guest| {
            if let Some(add) = add {
                guest.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            guest.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            guest.advancements_visible = visible;
            guest.advancements_sent = true;
        });
    }

    /// `ServerPlayer.tick`: publish this player's initial or dirty progress,
    /// separately from the connection's health and experience packets.
    pub fn flush_progress(
        &mut self,
        level: HubLevelId,
        conn: u32,
        players: &mut impl PlayerProgress,
    ) {
        if let Some(i) = self.guests.connection_index(conn)
            && self.here(level, &self.guests[i])
        {
            self.sync_progress(i, players);
        }
    }

    fn sync_progress(&mut self, i: usize, players: &mut impl PlayerProgress) {
        let Some(mut progress) = players.progress_parts(self.guests[i].player) else {
            return;
        };
        let g = &self.guests[i];
        if g.advancements_sent {
            self.flush_advancements(i, &mut progress, true);
            return;
        }
        if progress.data.disk_loaded {
            self.flush_advancements(i, &mut progress, true);
            self.guests.update(i, |g| g.advancements_sent = true);
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let sync = self.sync.clone();
        if self.mods_loaded {
            self.native_advancement_grants.push(TickGrants {
                conn: g.conn,
                player: g.uuid,
                entity_id: g.entity_id,
                name: g.name.clone(),
                now_millis: now,
                first_tick: true,
                grants: sync.advancements.tick_candidates(progress.advancements),
                sync,
            });
        } else {
            self.guests.update(i, |g| {
                let first = sync.advancements.first_tick(
                    &sync,
                    now,
                    progress.advancements,
                    &mut progress.data.recipe_book,
                );
                if let Some(add) = first.recipe_book_add {
                    g.send(&raw(ids::RECIPE_BOOK_ADD, add));
                }
                // The game's TICK trigger may already have awarded these in
                // this turn. Publish each recipe only once.
                progress
                    .recipes_unlocked
                    .retain(|id| !first.recipes.contains(id));
                g.send(&raw(ids::UPDATE_ADVANCEMENTS, first.update_advancements));
                g.advancements_visible = sync.advancements.visibility(progress.advancements);
                progress.advancements_changed.clear();
                g.advancements_sent = true;
            });
        }
    }

    fn flush_advancements(&mut self, i: usize, progress: &mut ProgressParts<'_>, show: bool) {
        let sync = self.sync.clone();
        self.guests.update(i, |g| {
            let mut unlocked = std::mem::take(&mut *progress.recipes_unlocked);
            // A recipe given and taken before this flush must not reappear.
            unlocked.retain(|id| progress.data.recipe_book.knows(id));
            if let Some(add) = sync.advancements.recipes_added(&unlocked, &sync) {
                g.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            let changed = std::mem::take(&mut *progress.advancements_changed);
            if let Some(update) = sync.advancements.update(
                &sync,
                progress.advancements,
                &mut g.advancements_visible,
                &changed,
                show,
            ) {
                g.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            }
        })
    }

    /// ClientboundAwardStatsPacket (`ServerStatsCounter.sendStats`): each
    /// statistic as its type and value by network id (`Stat.STREAM_CODEC`),
    /// then its count. Statistics the registries don't know are left out.
    pub fn send_stats(&self, conn: u32, stats: &[(String, String, i32)]) {
        let known: Vec<(i32, i32, i32)> = stats
            .iter()
            .filter_map(|(ty, key, count)| {
                let values = match ty.as_str() {
                    "minecraft:mined" => "minecraft:block",
                    "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
                    "minecraft:custom" => "minecraft:custom_stat",
                    _ => "minecraft:item",
                };
                Some((
                    self.sync.id("minecraft:stat_type", ty)?,
                    self.sync.id(values, key)?,
                    *count,
                ))
            })
            .collect();
        let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
        w.varint(known.len() as i32);
        for (ty, value, count) in known {
            w.varint(ty);
            w.varint(value);
            w.varint(count);
        }
        self.send_to(conn, &raw(ids::AWARD_STATS, w.data));
    }

    /// Acknowledge a block interaction (ClientboundBlockChangedAckPacket).
    /// ServerGamePacketListenerImpl.ackBlockChangesUpTo: sent with the next tick's block
    /// changes (`tick`).
    pub fn ack(&self, conn: u32, sequence: i32) {
        if sequence >= 0
            && let Some(g) = self.guest(conn)
        {
            g.ack_up_to.set(g.ack_up_to.get().max(sequence));
        }
    }

    /// Set a guest's game mode and tell everyone (ServerPlayer.setGameMode).
    pub fn set_game_mode(
        &mut self,
        conn: u32,
        mode: i32,
        world: &World,
        collision: Option<&BlockCollisionRegistry<'_>>,
        players: &mut impl PlayerBodies,
    ) {
        let Some(to) = GameMode::from_id(mode) else {
            return;
        };
        let Some(player) = self.guest(conn).map(|g| g.player) else {
            return;
        };
        let Some(now) = players.mode_view(player) else {
            return;
        };
        let from = (now.mode, now.abilities);
        self.apply_game_mode_transition(conn, from, to, world, collision, players);
    }

    /// `ServerPlayer.setGameMode` for a record already holding `to`, or about to: from the mode and abilities the player had, `false` when nothing changed.
    pub fn apply_game_mode_transition(
        &mut self,
        conn: u32,
        from: (GameMode, PlayerAbilities),
        to: GameMode,
        world: &World,
        collision: Option<&BlockCollisionRegistry<'_>>,
        players: &mut impl PlayerBodies,
    ) -> bool {
        let Some(player) = self.guest(conn).map(|g| g.player) else {
            return false;
        };
        let Some(now) = players.mode_view(player) else {
            return false;
        };
        let abilities_changed = now.abilities != from.1;
        if to == from.0 {
            // Only a mod's write to the abilities: the client hears them, nobody else.
            if abilities_changed && let Some(g) = self.guest(conn) {
                g.send(&now.abilities_packet());
            }
            return abilities_changed;
        }
        let applied = now.mode == to;
        let mut transition = from.1;
        transition.update_for_mode(to.id());
        {
            let mut mode = players.mode_parts(player).expect(NO_RECORD);
            mode.change_game_mode(to);
            // A turn exit already holds the final abilities, which a mod may have written after the change.
            if !applied {
                *mode.abilities = transition;
            }
        }
        let may_land = to != GameMode::Spectator && transition.flying;
        if may_land && let Some(binding) = collision {
            let bounds = {
                let body = players.body_view(player).expect(NO_RECORD);
                let mode = players.mode_view(player).expect(NO_RECORD);
                self.guest(conn)
                    .expect("the guest was found above")
                    .bounds(body, mode)
            };
            let mut scene = SceneCollisions {
                world,
                binding,
                subject: None,
            };
            if in_range_of_ground(&mut scene, bounds) {
                transition.flying = false;
                if !applied {
                    players
                        .mode_parts(player)
                        .expect(NO_RECORD)
                        .abilities
                        .flying = false;
                }
            }
        }
        let packet = C::PlayerAbilities(transition.packet());
        let Some(g) = self.guest(conn) else {
            return false;
        };
        g.send(&packet);
        let (uuid, online) = (g.uuid, g.participates_online());
        if online {
            self.broadcast(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 4,
                entries: vec![play::PlayerInfo {
                    uuid,
                    game_mode: Some(to.id()),
                    ..Default::default()
                }],
            }));
        }
        let last = players
            .mode_view(player)
            .expect(NO_RECORD)
            .abilities
            .packet();
        let sent = transition.packet();
        let diverged = last.flags != sent.flags
            || last.flying_speed != sent.flying_speed
            || last.walking_speed != sent.walking_speed;
        if let Some(g) = self.guest(conn) {
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::CHANGE_GAME_MODE,
                param: to.id() as f32,
            }));
            g.send(&packet);
            if diverged {
                g.send(&C::PlayerAbilities(last));
            }
        }
        true
    }

    /// A player's nickname changed (None: their name again): kept for chat,
    /// and the Tab list shows it (PlayerInfo UPDATE_DISPLAY_NAME for
    /// everyone).
    pub fn set_nickname(&mut self, uuid: u128, nickname: Option<String>) {
        match nickname {
            Some(n) => self.nicknames.insert(uuid, n),
            None => self.nicknames.remove(&uuid),
        };
        let Some(guest) = self
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.participates_online())
        else {
            return;
        };
        let display_name = self.tab_list_name(uuid, &guest.name);
        self.broadcast(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 0x20,
            entries: vec![play::PlayerInfo {
                uuid,
                display_name: Some(display_name),
                ..Default::default()
            }],
        }));
    }

    pub fn disconnect_all(&mut self) {
        let reason = translatable("multiplayer.disconnect.server_shutdown", &[]);
        for g in &self.guests {
            g.sender.disconnect(reason.clone());
        }
    }
}

impl Hub {
    pub fn item_name(&self, id: i32) -> Option<std::sync::Arc<str>> {
        self.sync
            .builtin
            .get("minecraft:item")?
            .name(id)
            .map(std::sync::Arc::from)
    }
    /// A stack a client sent (`SetCreativeModeSlot`), read with this
    /// server's registries.
    pub fn stack_from_network(&self, s: &sunrise_protocol::item::Stack) -> crate::items::ItemStack {
        crate::item_sync::from_network(s, &self.sync.builtin, &self.sync.dynamic)
    }
}

/// The packets of one player handled in a tick; the rest wait for the next.
const PACKETS_PER_TICK: usize = 400;
/// Legacy ordinary-packet transport counter, still used by conn::Undrained.
/// Hub retention uses provider byte credit instead; raw input never uses this cap.
pub(crate) const INBOX_LIMIT: usize = 20 * PACKETS_PER_TICK;
/// Legacy ordinary-packet transport wire counter, not a Hub inbox quota.
pub(crate) const INBOX_BYTES: usize = 16 << 20;

/// The `minecraft:gravity` attribute of a player.
const PLAYER_GRAVITY: f64 = 0.08;

/// `ServerGamePacketListenerImpl.getMaximumFlyingTicks`: 80 ticks, more where
/// gravity is weaker, none at all (never kicked) without gravity.
/// `ServerGamePacketListenerImpl.noBlocksAround` over a box: every block from `lo` to `hi` is
/// `isAir()` (`air`'s state table), in loaded chunks (a chunk not loaded yet is not known to be air).
pub fn no_blocks_in(world: &World, lo: [f64; 3], hi: [f64; 3], air: &ChunkEncoder) -> bool {
    let cell = |v: f64| v.floor() as i32;
    (cell(lo[0])..=cell(hi[0])).all(|x| {
        (cell(lo[2])..=cell(hi[2])).all(|z| {
            world.loaded(x, z)
                && (cell(lo[1])..=cell(hi[1])).all(|y| air.is_air(world.block(x, y, z).0))
        })
    })
}

fn maximum_flying_ticks(gravity: f64) -> i32 {
    if gravity < f64::from(1.0E-5_f32) {
        return i32::MAX;
    }
    let modifier = 0.08 / gravity;
    // Mth.ceil is (int) with a floor correction; a double past int range
    // saturates like the Java cast.
    (80.0 * modifier.max(1.0)).ceil() as i32
}

fn invalid_movement() -> Tag {
    translatable("multiplayer.disconnect.invalid_player_movement", &[])
}

fn raw(id: i32, payload: Vec<u8>) -> C {
    C::Unknown(id, payload)
}

/// ClientboundTickingStatePacket: the tick rate and whether the game is frozen.
fn ticking_state(rate: f32, frozen: bool) -> C {
    let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
    w.f32(rate);
    w.bool(frozen);
    raw(ids::TICKING_STATE, w.data)
}

/// What the others see of a guest's body, from its server-side state.
pub fn guest_body(
    body: BodyPartsRef<'_>,
    mode: ModePartsRef<'_>,
    progress: ProgressPartsRef<'_>,
) -> BodyFlags {
    let m = body.body.motion();
    BodyFlags {
        gliding: body.body.fall_flying(),
        swimming: m.is_some_and(|m| m.swimming),
        pose: m.map(|m| m.pose),
        flying: mode.abilities.flying,
        spin_attack: m.is_some_and(|m| m.auto_spin_attack_ticks > 0),
        on_fire: m.is_some_and(crate::motion::PlayerMotion::is_on_fire),
        // ServerPlayer.updateInvisibilityStatus: a spectator is always invisible.
        invisible: progress.effects.get("invisibility").is_some() || mode.spectator(),
        glowing: progress.effects.get("glowing").is_some(),
    }
}

/// The particles and ambience of a player's effect meta; none carried is the empty list and not ambient.
fn effect_slots(meta: &[(u8, i32, Value)]) -> (Option<&Particles>, bool) {
    use crate::store::classes_generated::LivingEntityC as Living;
    let (mut particles, mut ambient) = (None, false);
    for (index, _, value) in meta {
        match value {
            Value::Particles(list) if *index == Living::DATA_EFFECT_PARTICLES.index() => {
                particles = Some(list);
            }
            Value::Bool(on) if *index == Living::DATA_EFFECT_AMBIENCE_ID.index() => {
                ambient = *on;
            }
            _ => {}
        }
    }
    (particles, ambient)
}

fn permission_of(g: &Guest, players: &(impl PlayerRecords + ?Sized)) -> u8 {
    players.mode_view(g.player).expect(NO_RECORD).permission
}

fn game_mode_of(g: &Guest, players: &impl PlayerRecords) -> i32 {
    players.mode_view(g.player).expect(NO_RECORD).game_mode()
}

fn abilities_packet_of(g: &Guest, players: &impl PlayerRecords) -> C {
    players
        .mode_view(g.player)
        .expect(NO_RECORD)
        .abilities_packet()
}

/// The profile properties the player list gives a player: those it logged
/// in with, or for the integrated server's owner (who logs in with none) the
/// signed-in account's, once fetched (`IntegratedServer.getSingleplayerProfile`).
fn listed_properties(
    logged_in: &[sunrise_core::profile::AccountProperty],
    owner: bool,
    profile: Option<&super::OwnerProfile>,
) -> Vec<sunrise_core::profile::AccountProperty> {
    match profile {
        Some(profile) if owner && logged_in.is_empty() => profile.properties().to_vec(),
        _ => logged_in.to_vec(),
    }
}

/// A guest's UUID with its non-empty attachments.
type PlayerAttachments<'m> = (u128, &'m sunrise_mod_runtime::attachments::Attachments);

/// A tracked holder's initial synced attachments: a guest's by UUID, an entity's by id.
fn attachments_of<'m>(
    holder: Holder,
    players: &crate::fast_hash::FxHashMap<i32, PlayerAttachments<'m>>, // LOOKUP
    entities: Option<
        &'m crate::fast_hash::FxHashMap<u32, sunrise_mod_runtime::attachments::Attachments>,
    >,
) -> Option<&'m sunrise_mod_runtime::attachments::Attachments> {
    match holder {
        // ORDER-FREE: a UUID names at most one guest.
        Holder::Player(uuid) => (players.values())
            .find(|&&(owner, _)| owner == uuid)
            .map(|&(_, map)| map),
        Holder::Entity(id) => entities.and_then(|maps| maps.get(&id)),
        _ => None,
    }
}

const EQUIPMENT_WIRE_SLOTS: usize = 8;

/// The source in wire slot order: hands, armor feet..head, body, saddle.
fn equipment_source(player: PlayerPartsRef<'_>, index: usize) -> Option<&ItemStack> {
    let items = player.items;
    match index {
        0 => items.inventory.get(player.selected)?.as_ref(),
        1 => items.offhand.as_ref(),
        2..=5 => items.armor[5 - index].as_ref(),
        6 => items.equipment[sunrise_items::equipment::BODY].as_ref(),
        7 => items.equipment[sunrise_items::equipment::SADDLE].as_ref(),
        _ => None,
    }
}

#[cfg(test)]
pub(super) mod tests {
    mod body_respawn_tests;
    mod carried_check_tests;
    mod cave_air_tests;
    mod collision_exclusion_tests;
    mod collision_part_tests;
    mod connection_group_sync_tests;
    mod debug_subscription_tests;
    mod desired_pose_tests;
    mod displace_tests;
    mod effect_meta_tests;
    mod entity_move_check_tests;
    mod first_tick_recipe_tests;
    mod keep_alive_owner_tests;
    mod live_player_limit_tests;
    mod main_hand_tests;
    mod ordered_inbox_tests;
    mod pending_move_bound_tests;
    mod pending_move_scope_tests;
    mod pending_move_tests;
    mod skin_parts_tests;
    mod sound_tests;
    use super::*;

    /// The body parts of the record behind guest `i`.
    pub(super) fn parts_of<'a>(
        hub: &Hub,
        slab: &'a mut crate::lan::TestSlab,
        i: usize,
    ) -> crate::lan::BodyParts<'a> {
        slab.body_parts(hub.guests[i].player).unwrap()
    }

    fn overworld(hub: &Hub) -> HubLevelId {
        hub.level_of("minecraft:overworld")
            .expect("overworld registered")
    }

    /// One tick's packet pass: a fresh pass freezes the connections first, a paused one resumes as it is.
    pub(super) fn drain_ingress(
        hub: &mut Hub,
        ctx: &mut TickCtx,
        players: &mut impl PlayerProgress,
    ) -> Vec<HostEvent> {
        if !hub.packets_paused() {
            hub.begin_ingress();
        }
        hub.drain_packets(
            ctx,
            players,
            &crate::store::riding::RidingGraph::<crate::store::occupant::ServerOccupant>::new(),
        )
    }

    /// The body values of the record behind guest `i`.
    pub(super) fn view_of<'a>(
        hub: &Hub,
        slab: &'a crate::lan::TestSlab,
        i: usize,
    ) -> crate::lan::BodyPartsRef<'a> {
        slab.body_view(hub.guests[i].player).unwrap()
    }

    /// The mode parts of the record behind guest `i`.
    pub(super) fn mode_parts_of<'a>(
        hub: &Hub,
        slab: &'a mut crate::lan::TestSlab,
        i: usize,
    ) -> crate::lan::ModeParts<'a> {
        slab.mode_parts(hub.guests[i].player).unwrap()
    }

    /// The mode values of the record behind guest `i`.
    pub(super) fn mode_of<'a>(
        hub: &Hub,
        slab: &'a crate::lan::TestSlab,
        i: usize,
    ) -> crate::lan::ModePartsRef<'a> {
        slab.mode_view(hub.guests[i].player).unwrap()
    }

    /// Moves guest `i`'s record to `x`, `z` at its current height.
    pub(super) fn move_to_xz(
        hub: &Hub,
        slab: &mut crate::lan::TestSlab,
        i: usize,
        [x, z]: [f64; 2],
    ) {
        let mut body = parts_of(hub, slab, i).body;
        let y = body.view().position()[1];
        body.set_position([x, y, z]);
    }

    /// Installs and settles a test body for `key`, as a placed player's record holds one.
    pub(in crate::lan) fn settle_test_body(
        slab: &mut crate::lan::TestSlab,
        key: crate::lan::PlayerKey,
    ) {
        let mut parts = slab.body_parts(key).unwrap();
        let pos = parts.body.view().position();
        parts.body.install(|_| {
            Box::new(crate::motion::PlayerMotion::for_test_at(
                sunrise_core::geometry::Vec3::new(pos[0], pos[1], pos[2]),
            ))
        });
        parts.body.settle(crate::lan::HealthApply::Always);
    }

    /// Queued one-shot fields wait out a change nobody sees, go in one built tag to
    /// every viewer, and are not sent again; a column sent whole doesn't lose them.
    #[test]
    fn client_update_fields_reach_every_viewer_once_and_wait_without_viewers() {
        use crate::block_entity_types::BlockEntityTypes;
        use crate::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields};
        use std::sync::atomic::AtomicUsize;
        use sunrise_core::nbt::{Compound, JavaString};
        static BUILT: AtomicUsize = AtomicUsize::new(0);
        let (mut hub, first, mut slab) = hub_with_a_guest();
        let builtin = sunrise_protocol::registry::Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            ["test:machine".into()],
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        hub.encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        hub.encoder.mod_update_tag = Some(|_, entity| {
            BUILT.fetch_add(1, Ordering::Relaxed);
            Some(entity.nbt.clone())
        });
        let pos = (1, 64, 3);
        let progress = (JavaString::from("progress"), Tag::Int(7));
        let effect = (JavaString::from("effect"), Tag::Int(23));
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(pos.0, pos.1, pos.2, 1);
        world.chunks.insert((0, 0), Arc::new(chunk));
        let machine = ModBlockEntity::new(
            "test:machine".into(),
            ModBlockEntityFields {
                nbt: Compound::from([progress.clone()]),
                ..Default::default()
            },
        );
        let revision = machine.revision();
        machine.set_client_update_fields(Compound::from([effect.clone()]));
        world
            .block_entities
            .insert(pos, BlockEntity::Mod(Box::new(machine)));
        world.open_block_log();
        world.log_block_change(pos);
        // Nobody has the chunk yet: no tag is built, and the fields wait.
        let level = overworld(&hub);
        hub.broadcast_block_changes(level, &mut world);
        assert_eq!(BUILT.load(Ordering::Relaxed), 0);
        assert!(first.try_recv().is_err());
        hub.guests.update(0, |g| _ = g.sent_chunks.insert((0, 0)));
        let (tx, second) = std::sync::mpsc::channel();
        let mut other = Guest::new(
            slab.alloc_at([0.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ada".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 64.0, 0.5],
            8,
        );
        other.placed = true;
        other.dimension = "minecraft:overworld".into();
        other.sent_chunks.insert((0, 0));
        hub.guests.push(other, &mut slab);
        let tags = |rx: &std::sync::mpsc::Receiver<crate::lan::Out>| {
            let mut tags = Vec::new();
            while let Ok(out) = rx.try_recv() {
                let crate::lan::Out::Packet(body) = out else {
                    continue;
                };
                let mut r = sunrise_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                if let Ok(C::BlockEntityData(packet)) = C::decode(id, r.rest()) {
                    assert_eq!(packet.pos, [pos.0, pos.1, pos.2]);
                    tags.push(packet.tag);
                }
            }
            tags
        };
        // The column goes whole in the same broadcast: the change is kept for the fields.
        world.bulk_log.insert((0, 0));
        world.log_block_change(pos);
        world.log_block_change(pos);
        hub.broadcast_block_changes(level, &mut world);
        let once = Tag::Compound(Compound::from([progress.clone(), effect]));
        for viewer in [&first, &second] {
            assert_eq!(tags(viewer), std::slice::from_ref(&once));
        }
        let built = BUILT.load(Ordering::Relaxed);
        world.log_block_change(pos);
        hub.broadcast_block_changes(level, &mut world);
        let plain = Tag::Compound(Compound::from([progress.clone()]));
        for viewer in [&first, &second] {
            assert_eq!(tags(viewer), std::slice::from_ref(&plain));
        }
        assert_eq!(BUILT.load(Ordering::Relaxed), built + 1);
        let BlockEntity::Mod(machine) = &world.block_entities[&pos] else {
            unreachable!();
        };
        assert_eq!(machine.revision(), revision);
        assert_eq!(machine.nbt, Compound::from([progress]));
    }

    #[test]
    fn unencodable_block_entity_nbt_is_skipped_without_forging_end_tag() {
        use crate::{
            block_entity_types::BlockEntityTypes,
            containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields},
            lan::chunks::ChunkEncoder,
        };
        use sunrise_core::nbt::{Compound, JavaString, Tag};

        let mut deep = Tag::Byte(1);
        for _ in 0..515 {
            deep = Tag::Compound(Compound::from([("child".into(), deep)]));
        }
        let deep_compound = Compound::from([("nested".into(), deep)]);
        let ok_compound = Compound::from([(JavaString::from("ok"), Tag::Int(5))]);

        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let builtin = sunrise_protocol::registry::Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            [],
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        hub.encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        hub.encoder.mod_update_tag = Some(|_, entity| Some(entity.nbt.clone()));

        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let bad_pos = (1, 64, 3);
        let ok_pos = (17, 64, 3);
        let mut bad_chunk = Chunk::empty(0, 0);
        bad_chunk.lit = true;
        bad_chunk.set(1, 64, 3, 1);
        let mut ok_chunk = Chunk::empty(1, 0);
        ok_chunk.lit = true;
        ok_chunk.set(1, 64, 3, 1);
        world.chunks.insert((0, 0), Arc::new(bad_chunk));
        world.chunks.insert((1, 0), Arc::new(ok_chunk));
        world.block_entities.insert(
            bad_pos,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:machine".into(),
                ModBlockEntityFields {
                    nbt: deep_compound,
                    ..Default::default()
                },
            ))),
        );
        world.block_entities.insert(
            ok_pos,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:machine".into(),
                ModBlockEntityFields {
                    nbt: ok_compound.clone(),
                    ..Default::default()
                },
            ))),
        );

        // 1. Chunk streaming: bad chunk is skipped, valid sibling streams with matching batch size.
        hub.guests.update(0, |g| {
            g.center = Some((0, 0));
            g.tracked_view = Some(((0, 0), g.view_distance));
            g.pending_chunks.insert(&pack((0, 0)));
            g.pending_chunks.insert(&pack((1, 0)));
            g.batch_quota = 4.0;
        });
        send_chunks(&mut hub, &mut world, &mut slab);
        let mut sent_chunks = Vec::new();
        let mut batch_sizes = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()).unwrap() {
                C::LevelChunkWithLight(p) => sent_chunks.push((p.x, p.z)),
                C::ChunkBatchFinished(p) => batch_sizes.push(p.size),
                _ => {}
            }
        }
        assert_eq!(sent_chunks, [(1, 0)]);
        assert_eq!(batch_sizes, [1]);
        assert!(hub.guests[0].pending_chunks.is_empty());
        assert!(!hub.guests[0].sent_chunks.contains(&(0, 0)));
        assert!(hub.guests[0].sent_chunks.contains(&(1, 0)));

        // 2. Block-change broadcast: bad update is dropped; valid update still reaches viewers.
        let level = overworld(&hub);
        hub.guests.update(0, |g| {
            g.sent_chunks.insert((0, 0));
        });
        world.open_block_log();
        world.log_block_change(bad_pos);
        world.log_block_change(ok_pos);
        hub.broadcast_block_changes(level, &mut world);
        let mut updates = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let C::BlockEntityData(p) = C::decode(id, r.rest()).unwrap() {
                updates.push((p.pos, p.tag));
            }
        }
        assert_eq!(updates, [([17, 64, 3], Tag::Compound(ok_compound))]);

        // 3. Single-connection support-block resend: BlockUpdate sends, bad BlockEntityData does not.
        hub.ticks = 300;
        hub.guests.update(0, |g| {
            g.joined_tick = 0;
            g.support_blocks_sent = 0;
        });
        parts_of(&hub, &mut slab, 0)
            .body
            .set_position([1.5, 65.0, 3.5]);
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level,
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        hub.force_send_player_support_blocks(0, &ctx, &mut slab);
        let mut saw_block_update = false;
        let mut saw_entity_data = false;
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()).unwrap() {
                C::BlockUpdate(p) if p.pos == [1, 64, 3] => saw_block_update = true,
                C::BlockEntityData(_) => saw_entity_data = true,
                _ => {}
            }
        }
        assert!(saw_block_update);
        assert!(!saw_entity_data);
    }

    #[test]
    fn has_chunk_resend_target_checks_owning_dimension_sent_chunks() {
        let (mut hub, _rx, _slab) = hub_with_a_guest();
        // Guest 0 is placed in overworld on loopback TCP, with no tracking view or sent chunks yet.
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (2, 3)));
        assert!(!hub.has_chunk_resend_target("minecraft:the_nether", (2, 3)));

        // A sent entry without an applied tracking view is not tracked (`Guest::tracks_chunk`).
        hub.guests.update(0, |g| _ = g.sent_chunks.insert((2, 3)));
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (2, 3)));

        // Inside the applied view, ownership belongs only to the guest's dimension.
        hub.guests.update(0, |g| g.center = Some((2, 3)));
        assert!(hub.has_chunk_resend_target("minecraft:overworld", (2, 3)));
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (2, 4)));
        assert!(!hub.has_chunk_resend_target("minecraft:the_nether", (2, 3)));

        // Switching the guest to the Nether moves the sent-chunk ownership to that dimension.
        hub.guests.update(0, |g| {
            g.dimension = "minecraft:the_nether".into();
        });
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (2, 3)));
        assert!(hub.has_chunk_resend_target("minecraft:the_nether", (2, 3)));
    }

    #[test]
    fn chunk_resend_respects_reduced_view_distance_before_update_view() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        hub.encoder = ChunkEncoder::new(
            [(Arc::<str>::from("minecraft:air"), false)],
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        hub.guests.update(0, |g| {
            g.center = Some((0, 0));
            g.tracked_view = Some(((0, 0), g.view_distance));
            g.sent_chunks.extend([(0, 0), (5, 0), (6, 0)]);
        });
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        for key in [(0, 0), (5, 0), (6, 0)] {
            world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        }
        assert!(hub.has_chunk_resend_target("minecraft:overworld", (0, 0)));
        assert!(hub.has_chunk_resend_target("minecraft:overworld", (5, 0)));
        assert!(hub.has_chunk_resend_target("minecraft:overworld", (6, 0)));

        world
            .chunk_resends
            .insert((0, 0), crate::world::ChunkResend::Ready);
        world
            .chunk_resends
            .insert((5, 0), crate::world::ChunkResend::Ready);
        world.chunk_resends.insert(
            (6, 0),
            crate::world::ChunkResend::WaitingLight { from_seq: 0 },
        );

        // Shrinking the radius updates the tracking view immediately without waiting for
        // `update_view` to prune `sent_chunks`.
        let old_radius = hub.guests[0].view_distance;
        hub.set_view_distance(2);
        let new_radius = hub.guests[0].view_distance;
        while rx.try_recv().is_ok() {}
        assert_eq!(hub.guests[0].center, Some((0, 0)));
        assert!(hub.guests[0].sent_chunks.contains(&(5, 0)));
        assert!(hub.has_chunk_resend_target("minecraft:overworld", (0, 0)));
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (5, 0)));
        assert!(!hub.has_chunk_resend_target("minecraft:overworld", (6, 0)));

        let level = overworld(&hub);
        hub.broadcast_block_changes(level, &mut world);
        let mut resent = Vec::new();
        while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::LevelChunkWithLight(packet)) = C::decode(id, r.rest()) {
                resent.push((packet.x, packet.z));
            }
        }
        assert_eq!(resent, vec![(0, 0)]);
        assert!(
            world.chunk_resends.is_empty(),
            "waiting resend outside the reduced view is dropped"
        );

        // `update_view` still prunes the columns that left the view even with the same centre.
        hub.update_view(level, 0, Some(&|_| Readiness::NotYet), &mut slab);
        let mut forgotten = Vec::new();
        let mut saw_center = false;
        while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()).unwrap() {
                C::ForgetLevelChunk(packet) => forgotten.push((packet.pos[0], packet.pos[1])),
                C::SetChunkCacheCenter(_) => saw_center = true,
                _ => {}
            }
        }
        // `dropChunk` in `difference`'s walk, by x then z over the old view's square: every chunk
        // that left the view and was not pending, the two sent ones and the never-sent alike.
        let mut expected = Vec::new();
        for x in -old_radius - 1..=old_radius + 1 {
            for z in -old_radius - 1..=old_radius + 1 {
                if vanilla_tracks(old_radius, x, z) && !vanilla_tracks(new_radius, x, z) {
                    expected.push((x, z));
                }
            }
        }
        assert!(expected.contains(&(5, 0)) && expected.contains(&(6, 0)));
        assert_eq!(forgotten, expected);
        assert!(!saw_center, "radius change at the same centre keeps centre");
        assert!(hub.guests[0].sent_chunks.contains(&(0, 0)));
        assert!(!hub.guests[0].sent_chunks.contains(&(5, 0)));
        assert!(!hub.guests[0].sent_chunks.contains(&(6, 0)));
    }

    /// A hub with one placed guest, the speed effect registered, and what the
    /// guest is sent.
    fn hub_with_a_guest() -> (
        Hub,
        std::sync::mpsc::Receiver<crate::lan::Out>,
        crate::lan::TestSlab,
    ) {
        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:mob_effect".to_string(),
            sunrise_protocol::registry::Ids::from_names(vec!["minecraft:speed".to_string()]),
        );
        hub_with_sync(sync)
    }

    #[test]
    fn is_op_follows_player_list_on_integrated_and_dedicated_servers() {
        let (mut hub, _rx, _slab) = hub_with_a_guest();
        let owner = 1u128;
        let level_0_op = 2u128;
        let guest = 3u128;

        hub.config.integrated = true;
        hub.config.guest_commands = true;
        hub.singleplayer_owner = Some(owner);
        hub.ops.insert(owner, 0);
        hub.ops.insert(level_0_op, 0);

        assert!(!hub.is_op(owner), "owner at level 0 while commands off");
        assert!(hub.is_op(level_0_op), "explicit level-0 op is still op");
        assert!(
            !hub.is_op(guest),
            "LAN guest_commands does not make guest op"
        );

        hub.ops.insert(owner, 4);
        assert!(hub.is_op(owner), "owner at level 4 while commands on");

        hub.config.integrated = false;
        hub.ops.insert(owner, 0);
        assert!(hub.is_op(owner), "dedicated level-0 op is op");
        assert!(!hub.is_op(guest), "dedicated non-op is not op");
    }

    #[test]
    fn integrated_default_permission_matches_custom_level_before_ops() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let owner_uuid = 99u128;
        let guest_uuid = hub.guests[0].uuid;
        let guest_name = hub.guests[0].name.clone();
        Arc::get_mut(&mut hub.lan.shared)
            .unwrap()
            .config
            .singleplayer_profile = Some(("Owner".into(), owner_uuid));
        hub.config.integrated = true;
        hub.ops.insert(owner_uuid, 0);
        hub.ops.insert(guest_uuid, 3);

        hub.allow_commands = true;
        hub.config.guest_commands = false;
        hub.refresh_permissions(&mut slab);
        assert_eq!(mode_of(&hub, &slab, 0).permission, 0);
        assert_eq!(hub.default_permission(guest_uuid, &guest_name), 0);
        assert_eq!(hub.default_permission(owner_uuid, "Owner"), 4);

        hub.config.guest_commands = true;
        hub.refresh_permissions(&mut slab);
        assert_eq!(mode_of(&hub, &slab, 0).permission, 2);
        assert_eq!(hub.default_permission(guest_uuid, &guest_name), 2);

        hub.allow_commands = false;
        hub.refresh_permissions(&mut slab);
        assert_eq!(mode_of(&hub, &slab, 0).permission, 3);
        assert_eq!(hub.default_permission(guest_uuid, &guest_name), 3);
        assert_eq!(hub.default_permission(owner_uuid, "Owner"), 0);
    }

    #[test]
    fn modprofile_guest_tree_survives_refresh_with_permissions() {
        for level in 0..=4 {
            let mut sync = SyncData::empty();
            sync.commands = Some(crate::lan::commands::CommandTree {
                root: serde_json::json!({"type":"root","children":{}}),
            });
            let (mut hub, rx, mut slab) = hub_with_sync(sync);
            *mode_parts_of(&hub, &mut slab, 0).permission = level;
            for refresh in [false, true] {
                if refresh {
                    hub.set_mod_commands(7, serde_json::json!({"children":{"plugin":{"type":"literal","executable":true}}}));
                }
                hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
                let crate::lan::Out::Packet(body) = rx.try_recv().unwrap() else {
                    panic!("packet");
                };
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                let play::Clientbound::Commands(packet) =
                    play::Clientbound::decode(id, &body[reader.position()..]).unwrap()
                else {
                    panic!("commands");
                };
                let root = &packet.nodes[packet.root as usize];
                let profile = root
                    .children
                    .iter()
                    .map(|&i| &packet.nodes[i as usize])
                    .find(|n| n.name == "modprofile");
                if level < 3 {
                    assert!(profile.is_none());
                } else {
                    let profile = profile.expect("admins receive modprofile on join and refresh");
                    assert!(profile.restricted && !profile.executable);
                    let actions: Vec<_> = profile
                        .children
                        .iter()
                        .map(|&i| {
                            let node = &packet.nodes[i as usize];
                            assert!(node.executable);
                            node.name.as_str()
                        })
                        .collect();
                    assert_eq!(actions, ["report", "start", "stop"]);
                }
                if refresh {
                    assert!(
                        root.children
                            .iter()
                            .any(|&i| packet.nodes[i as usize].name == "plugin")
                    );
                }
            }
        }
    }

    #[test]
    fn registered_bool_rule_reaches_guest_commands() {
        let mut sync = SyncData::empty();
        sync.commands = Some(crate::lan::commands::CommandTree {
            root: serde_json::json!({"type":"root","children":{"gamerule":{"type":"literal","permissions":{"permission":{"level":"gamemasters"}}}}}),
        });
        sync.builtin.registries.insert(
            "minecraft:command_argument_type".into(),
            sunrise_protocol::registry::Ids::from_names(
                play::ARGUMENT_TYPES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            ),
        );
        let (mut hub, rx, mut slab) = hub_with_sync(sync);
        let rule = crate::gamerules::Rule {
            name: "example:enabled".into(),
            category: "example:machines".into(),
            default: crate::gamerules::Value::Bool(true),
            min: 0,
            max: 0,
        };
        hub.rule_registry = Arc::new(
            crate::gamerules::RuleRegistry::with_mod_rules(&["example:machines".into()], &[rule])
                .unwrap(),
        );
        *mode_parts_of(&hub, &mut slab, 0).permission = 2;
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        let crate::lan::Out::Packet(body) = rx.try_recv().unwrap() else {
            panic!("packet")
        };
        let mut reader = sunrise_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let play::Clientbound::Commands(packet) =
            play::Clientbound::decode(id, &body[reader.position()..]).unwrap()
        else {
            panic!("commands")
        };
        let client =
            crate::command::network::from_packet(&packet, &crate::command::Dispatcher::new());
        let regs = crate::command::Registries {
            permission: 2,
            ..Default::default()
        };
        let line = "gamerule example:enabled ";
        let suggestions = client
            .client_suggestions(&client.parse(line, &regs), line.len(), &regs)
            .1
            .into_iter()
            .map(|s| s.text)
            .collect::<Vec<_>>();
        assert_eq!(suggestions, ["false", "true"]);
        assert!(
            client
                .parse("gamerule example:enabled false", &regs)
                .executable()
                .is_ok()
        );
    }

    #[test]
    fn guest_rule_tree_comes_from_session_registry() {
        let mut sync = SyncData::empty();
        sync.commands = Some(crate::lan::commands::CommandTree {
            root: serde_json::json!({"type":"root", "children": {
                "gamerule": {"type":"literal", "permissions":{"permission":{"level":"gamemasters"}},
                    "children":{"stale_rule":{"type":"literal"}}}
            }}),
        });
        sync.builtin.registries.insert(
            "minecraft:command_argument_type".into(),
            sunrise_protocol::registry::Ids::from_names(
                play::ARGUMENT_TYPES
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            ),
        );
        let (mut hub, rx, mut slab) = hub_with_sync(sync);
        hub.rule_registry = Arc::new(crate::gamerules::RuleRegistry::vanilla());
        *mode_parts_of(&hub, &mut slab, 0).permission = 2;
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        let crate::lan::Out::Packet(body) = rx.try_recv().unwrap() else {
            panic!("expected packet")
        };
        let mut reader = sunrise_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let play::Clientbound::Commands(packet) =
            play::Clientbound::decode(id, &body[reader.position()..]).unwrap()
        else {
            panic!("expected commands")
        };
        let root = packet.nodes.iter().find(|n| n.name == "gamerule").unwrap();
        let names: Vec<_> = root
            .children
            .iter()
            .map(|i| packet.nodes[*i as usize].name.clone())
            .collect();
        let mut expected: Vec<_> = hub
            .rule_registry
            .available_rules(false)
            .flat_map(|r| {
                [
                    r.name.clone(),
                    r.name.strip_prefix("minecraft:").unwrap().to_owned(),
                ]
            })
            .collect();
        expected.sort();
        assert_eq!(names, expected);
        let client =
            crate::command::network::from_packet(&packet, &crate::command::Dispatcher::new());
        let regs = crate::command::Registries {
            permission: 2,
            ..Default::default()
        };
        let suggestions = |line: &str| {
            client
                .client_suggestions(&client.parse(line, &regs), line.len(), &regs)
                .1
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
        };
        for (name, report_bounds) in [
            ("random_tick_speed", serde_json::json!({"min": 0})),
            (
                "max_snow_accumulation_height",
                serde_json::json!({"min": 0, "max": 8}),
            ),
        ] {
            let rule = packet.nodes.iter().find(|n| n.name == name).unwrap();
            let value = &packet.nodes[rule.children[0] as usize];
            assert_eq!(
                value.parser.as_ref().unwrap().1,
                match report_bounds.get("max") {
                    None => vec![1, 0, 0, 0, 0],
                    Some(_) => vec![3, 0, 0, 0, 0, 0, 0, 0, 8],
                }
            );
        }
        assert!(suggestions("gamerule keep_").contains(&"keep_inventory".to_owned()));
        assert_eq!(suggestions("gamerule keep_inventory "), ["false", "true"]);
        assert!(suggestions("gamerule max_snow_accumulation_height ").is_empty());
        assert!(
            client
                .parse("gamerule max_snow_accumulation_height 8", &regs)
                .executable()
                .is_ok()
        );
        assert!(
            client
                .parse("gamerule max_snow_accumulation_height 9", &regs)
                .executable()
                .is_err()
        );
        assert!(!names.iter().any(|n| n.contains("max_minecart_speed")));
        let tree = hub.sync.commands.as_ref().unwrap();
        let enabled = tree.packet_with_features(
            2,
            false,
            &hub.sync.builtin,
            &serde_json::Value::Null,
            &[crate::gamerules::MINECART_IMPROVEMENTS.to_owned()],
            &hub.rule_registry,
        );
        let root = enabled.nodes.iter().find(|n| n.name == "gamerule").unwrap();
        let names: Vec<_> = root
            .children
            .iter()
            .map(|i| enabled.nodes[*i as usize].name.clone())
            .collect();
        let mut expected: Vec<_> = hub
            .rule_registry
            .available_rules(true)
            .flat_map(|r| {
                [
                    r.name.clone(),
                    r.name.strip_prefix("minecraft:").unwrap().to_owned(),
                ]
            })
            .collect();
        expected.sort();
        assert_eq!(names, expected);
        assert!(
            !hub.commands_packet(0)
                .nodes
                .iter()
                .any(|n| n.name == "gamerule")
        );
        let registry = hub.rule_registry.clone();
        hub.reload_resources(hub.sync.clone(), &mut AdvancementOwners::at_rest(&mut slab));
        assert!(Arc::ptr_eq(&registry, &hub.rule_registry));
    }

    /// A hub with one placed guest, no network listener, and the test's registries.
    pub(in crate::lan) fn hub_with_sync(
        sync: SyncData,
    ) -> (
        Hub,
        std::sync::mpsc::Receiver<crate::lan::Out>,
        crate::lan::TestSlab,
    ) {
        hub_with_net(
            sync,
            crate::lan::NetConfig {
                announce: false,
                listen: false,
                ..crate::lan::NetConfig::loopback(0, "EffectSyncTest".into(), 2)
            },
        )
    }

    /// [`hub_with_sync`] on a network started from `config`.
    fn hub_with_net(
        mut sync: SyncData,
        config: crate::lan::NetConfig,
    ) -> (
        Hub,
        std::sync::mpsc::Receiver<crate::lan::Out>,
        crate::lan::TestSlab,
    ) {
        sync.add_vanilla_dimension_types();
        let sync = std::sync::Arc::new(sync);
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(std::sync::Arc<str>, bool); 0],
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        let hub_config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let mut hub = Hub::new(
            lan,
            sync,
            encoder,
            hub_config,
            crate::test_resources::loop_context(
                sunrise_world::native_load_context::LoopSide::Server,
            ),
        );
        hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut slab = crate::lan::TestSlab::default();
        let mut bob = Guest::new(
            slab.alloc_at([0.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 1,
                uuid: 1,
                name: "Bob".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            1,
            [0.5, 64.0, 0.5],
            8,
        );
        bob.placed = true;
        bob.dimension = "minecraft:overworld".into();
        hub.guests.push(bob, &mut slab);
        (hub, rx, slab)
    }

    /// ServerClockManager.createFullSyncPacket: every clock goes with its own total and rate, so
    /// a paused pack clock is not told to advance at the Overworld's rate, nor given the End's
    /// total.
    #[test]
    fn a_full_time_sync_sends_each_clocks_own_state() {
        let mut sync = SyncData::empty();
        let clocks = [
            "minecraft:overworld",
            "minecraft:the_end",
            "demo:moon",
            "demo:unmet",
        ];
        sync.dynamic.registries.insert(
            "minecraft:world_clock".into(),
            clocks.iter().map(|n| (n.to_string(), None)).collect(),
        );
        let (mut hub, _rx, _slab) = hub_with_sync(sync);
        let layout = sunrise_world::clock_layout::ClockLayout::new([
            Box::from("demo:moon"),
            Box::from("demo:unmet"),
        ]);
        let key = clock_sync::ClockSyncKey {
            hub: hub.identity(),
            world: 1,
            layout: layout.id(),
            clocks: 1,
            advance_time: true,
            wire: hub.sync_generation(),
        };
        hub.publish_clocks(key, &layout, |id| match layout.name(id) {
            "minecraft:overworld" => (1_000, 0.0, 2.0),
            "minecraft:the_end" => (700, 0.0, 1.0),
            "demo:moon" => (42, 0.0, 0.0),
            _ => (0, 0.0, 0.0),
        })
        .unwrap();
        let states: Vec<_> = hub
            .clock_rows()
            .iter()
            .map(|c| (c.clock, c.total_ticks, c.rate))
            .collect();
        assert_eq!(
            states,
            [(0, 1_000, 2.0), (1, 700, 1.0), (2, 42, 0.0), (3, 0, 0.0)]
        );
    }

    #[test]
    fn an_empty_advancement_tree_still_sends_a_first_reset_after_staging() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let level = overworld(&hub);
        hub.mods_loaded = true;
        hub.sync_player_state(0, &mut slab);
        assert!(hub.native_advancement_grants.is_empty());
        hub.flush_progress(level, 1, &mut slab);
        let task = hub.native_advancement_grants.pop().unwrap();
        assert!(task.grants.is_empty());
        let before: Vec<_> = rx.try_iter().collect();
        assert!(!before.iter().any(|out| match out {
            crate::lan::Out::Packet(body) =>
                sunrise_protocol::buf::Reader::new(body).varint().ok()
                    == Some(ids::UPDATE_ADVANCEMENTS),
            _ => false,
        }));
        hub.finish_native_first_tick(&task, &[], &mut AdvancementOwners::at_rest(&mut slab));
        let found = rx.try_iter().any(|out| match out {
            crate::lan::Out::Packet(body) => {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                reader.varint().ok() == Some(ids::UPDATE_ADVANCEMENTS)
                    && reader.bool().ok() == Some(true)
            }
            _ => false,
        });
        assert!(found, "the first packet resets the client's empty tree");
        hub.flush_progress(level, 1, &mut slab);
        assert!(
            hub.native_advancement_grants.is_empty(),
            "an empty tree publishes its initial snapshot only once"
        );
    }

    /// Installation never bypasses the per-recipient send.
    #[test]
    fn stored_mod_commands_are_not_sent_until_asked() {
        let (mut hub, rx, slab) = hub_with_a_guest();
        let trees = |rx: &std::sync::mpsc::Receiver<crate::lan::Out>| {
            let mut sent = 0;
            while let Ok(out) = rx.try_recv() {
                if let crate::lan::Out::Packet(body) = out {
                    let mut r = sunrise_protocol::buf::Reader::new(&body);
                    let pid = r.varint().unwrap();
                    if let Ok(C::Commands(_)) = C::decode(pid, r.rest()) {
                        sent += 1;
                    }
                }
            }
            sent
        };
        let first = serde_json::json!({"hello": {}});
        assert!(hub.set_mod_commands(0, first.clone()));
        assert!(!hub.set_mod_commands(0, first));
        assert_eq!(hub.mod_commands_key(), Some(0));
        assert_eq!(trees(&rx), 0, "installing the tree sends no packets");
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        assert_eq!(trees(&rx), 1);
    }

    /// `onGameRuleChanged`: a changed `reduced_debug_info` reaches each player
    /// as their own entity event 22 / 23, and an unchanged one sends nothing.
    #[test]
    fn reduced_debug_info_changes_reach_players_as_entity_events() {
        let (mut hub, rx, _slab) = hub_with_a_guest();
        let id = hub.guests[0].entity_id;
        hub.set_reduced_debug_info(false);
        assert!(sent_entity_events(&rx).is_empty());
        hub.set_reduced_debug_info(true);
        hub.set_reduced_debug_info(true);
        assert_eq!(sent_entity_events(&rx), vec![(id, 22)]);
        hub.set_reduced_debug_info(false);
        assert_eq!(sent_entity_events(&rx), vec![(id, 23)]);
    }

    /// `ServerLevel.broadcastEntityEvent`: an entity event reaches the guest
    /// tracking the entity and the guest whose player it is, but not a guest
    /// that does not track it, even one well within 128 blocks.
    #[test]
    fn entity_events_reach_tracking_players_and_self() {
        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:entity_type".into(),
            sunrise_protocol::registry::Ids::from_names(vec!["minecraft:mooshroom".into()]),
        );
        let (mut hub, rx, mut slab) = hub_with_sync(sync);
        let own = hub.guests[0].entity_id;
        hub.guests.update(0, |g| g.sent_chunks.insert((0, 0)));
        use crate::lan::entity::{FixtureRow, TrackFixture};
        let near = FixtureRow::new(37, 37, mod_api::__private::entity_types::MOOSHROOM)
            .at([0.5, 64.0, 0.5]);
        // In a chunk the guest was not sent, so it is not tracked.
        let mut untracked = near.clone().at([100.5, 64.0, 0.5]);
        (untracked.id, untracked.uuid) = (38, 38);
        let mut fx = TrackFixture::new().with(near).with(untracked);
        let level = overworld(&hub);
        let present = fx.keys();
        hub.track_level_entities(
            level,
            TrackPhase::Scheduled,
            &present,
            &mut fx,
            None,
            &mut slab,
        );
        assert!(hub.guests[0].tracker.is_tracking(37));
        assert!(!hub.guests[0].tracker.is_tracking(38));
        while rx.try_recv().is_ok() {}
        hub.entity_event(level, 37, 2);
        hub.entity_event(level, 38, 2);
        hub.entity_event(level, own, 35);
        assert_eq!(sent_entity_events(&rx), vec![(37, 2), (own, 35)]);
    }

    /// The entity events (id, event) the guest was sent, in order.
    fn sent_entity_events(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<(i32, i8)> {
        let mut sent = Vec::new();
        while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let pid = r.varint().unwrap();
            if let Ok(C::EntityEvent(p)) = C::decode(pid, r.rest()) {
                sent.push((p.id, p.event));
            }
        }
        sent
    }

    /// The blocks the guest was sent as `ClientboundBlockUpdatePacket`s, in order, with the
    /// state each one carries.
    fn sent_block_updates(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<([i32; 3], i32)> {
        let mut sent = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::BlockUpdate(p)) = C::decode(id, r.rest()) {
                sent.push((p.pos, p.state));
            }
        }
        sent
    }

    /// A world whose blocks at y = 63 are `state` under the four chunks around the origin.
    fn floor_at(state: u32) -> World {
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        for cz in -1..=0 {
            for cx in -1..=0 {
                let mut chunk = crate::chunk::Chunk::empty(cx, cz);
                for z in 0..16 {
                    for x in 0..16 {
                        chunk.set(x, 63, z, state);
                    }
                }
                chunk.lit = true;
                world.chunks.insert((cx, cz), std::sync::Arc::new(chunk));
            }
        }
        world
    }

    /// One tick of the hub that handles a single packet from the guest.
    fn tick_packet(hub: &mut Hub, world: &mut World, packet: S, slab: &mut crate::lan::TestSlab) {
        hub.guests
            .inbox_mut(0)
            .unwrap()
            .push_back(crate::lan::guest::InboxItem::uncredited(packet));
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let mut ctx = TickCtx {
            level: overworld(hub),
            game_time: 0,
            sea_level: 63,
            world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        let _ = drain_ingress(hub, &mut ctx, slab);
    }

    /// One tick of the hub that handles a single position move from the guest.
    fn tick_guest_move(
        hub: &mut Hub,
        world: &mut World,
        to: [f64; 3],
        flags: u8,
        slab: &mut crate::lan::TestSlab,
    ) {
        // One position move per client tick (receivedPositionThisTick).
        {
            let value = false;
            hub.guests.update(0, |g| g.position_this_tick = value);
        }
        tick_packet(
            hub,
            world,
            S::MovePlayerPos(play::MovePlayerPos {
                x: to[0],
                y: to[1],
                z: to[2],
                flags,
            }),
            slab,
        );
    }

    /// A mod menu whose part keeps it open (`menu_still_valid`) still closes
    /// when its player changes level or respawns: those close it without
    /// asking `stillValid` (`ServerPlayer.closeContainer`).
    #[test]
    fn level_change_and_respawn_close_the_menu_but_keep_book_flags() {
        let mod_type: &'static crate::containers::ModMenuType =
            Box::leak(Box::new(crate::containers::ModMenuType {
                id: "test:kept",
                owner: "test",
                slots: 27,
                player_inventory: true,
                player_equipment: false,
                data_slots: 0,
                owned_slots: None,
                results: vec![],
                inputs: Vec::new(),
                links: None,
                crafting: None,
            }));
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let k = (0, 64, 40);
        world
            .block_entities
            .insert(k, crate::containers::BlockEntity::Chest(vec![None; 27]));
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        let open = |hub: &mut Hub| {
            hub.guests.update(0, |g| {
                g.menu = Some(super::super::menu::Menu {
                    window: 1,
                    active_chest: None,
                    kind: 2,
                    pos: Some(k),
                    slots: super::super::menu::Slots::Block(k),
                    size: 27,
                    state: 0,
                    sent: Vec::new(),
                    drag: None,
                    sent_data: Vec::new(),
                    reported_unsent_data_len: None,
                    blockless_data: Vec::new(),

                    mod_type: Some(mod_type),
                    registry_id: "test:kept".into(),
                    craft: None,
                    links: Vec::new(),
                    asks_still_valid: true,
                    opening_item: None,
                    block_openers: crate::lan::menu::Slots::Block(k)
                        .block_openers(&*ctx.world, Some(k)),
                    opener_block: None,
                    removed: false,
                    slot_changed_seen: None,
                });
            });
        };
        let flags = crate::recipe_book::BookFlags {
            open: true,
            filtering: true,
        };
        let key = hub.guests[0].player;
        let book =
            crate::recipe_book::placement_sync::ResourceId::try_from("test:cooking".to_owned())
                .unwrap();
        slab.record_mut(key)
            .unwrap()
            .data
            .recipe_book
            .custom
            .set(&book, flags);
        open(&mut hub);
        let change = hub.begin_level_change(0, [100.5, 49.0, 0.5], 0.0, None, 0, &ctx, &mut slab);
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        hub.finish_level_change(0, change, false, &ctx, &mut slab);
        assert!(hub.guests[0].menu.is_none());
        let book_of = |slab: &crate::lan::TestSlab| {
            slab.record(key)
                .unwrap()
                .data
                .recipe_book
                .custom
                .get("test:cooking")
        };
        assert_eq!(book_of(&slab), flags);
        open(&mut hub);
        hub.remove_player_for_respawn(0, &mut slab);
        hub.begin_respawn(0, [0.5, 64.0, 0.5], None, false, &ctx, &mut slab);
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        hub.finish_respawn(0, &mut slab);
        assert!(hub.guests[0].menu.is_none());
        assert_eq!(book_of(&slab), flags);
    }

    /// `PlayerList.sendAllPlayerInfo`: a respawn sends the replacement's held slot, which the
    /// client still holds the old selection of.
    #[test]
    fn a_respawn_sends_the_replacements_held_slot() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        let key = hub.guests[0].player;
        slab.record_mut(key).unwrap().selected = 4;
        hub.remove_player_for_respawn(0, &mut slab);
        hub.begin_respawn(0, [0.5, 64.0, 0.5], None, false, &ctx, &mut slab);
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        while rx.try_recv().is_ok() {}
        hub.finish_respawn(0, &mut slab);
        let mut held = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let C::SetHeldSlot(p) = C::decode(id, r.rest()).unwrap() {
                held.push(p.slot);
            }
        }
        assert_eq!(held, [slab.record(key).unwrap().selected as i32]);
    }

    /// `ServerGamePacketListenerImpl.forceSendPlayerSupportBlocks`: a client that says it stands
    /// while the last move the server resolved came down onto nothing is sent the blocks under
    /// its box again (its four corners, each once), so a client that missed a block change cannot
    /// stay standing on air. At most once every 200 ticks of the connection.
    #[test]
    fn a_guest_standing_on_nothing_is_sent_the_blocks_below_it() {
        // Block state 1 is stone in the vanilla registry order.
        const STONE: u32 = 1;
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        {
            let value = 0;
            hub.guests.update(0, |g| g.load_timeout = value);
        }
        // Across a block corner: the box's four corners are four different blocks.
        parts_of(&hub, &mut slab, 0)
            .body
            .set_position([0.0, 64.0, 0.0]);
        let mut world = floor_at(STONE);
        // The connection's 200th tick is the first that may send: vanilla starts the count at 0.
        hub.ticks = 199;
        tick_guest_move(&mut hub, &mut world, [0.0, 64.0, 0.0], 1, &mut slab);
        assert!(
            sent_block_updates(&rx).is_empty(),
            "the first 200 ticks of a connection send nothing"
        );
        hub.ticks = 200;
        tick_guest_move(&mut hub, &mut world, [0.0, 64.0, 0.0], 1, &mut slab);
        assert_eq!(
            sent_block_updates(&rx),
            vec![
                ([-1, 63, -1], STONE as i32),
                ([0, 63, -1], STONE as i32),
                ([-1, 63, 0], STONE as i32),
                ([0, 63, 0], STONE as i32),
            ],
            "the four blocks under the box, each once, with the server's states"
        );
        // A tick later: the next 200 have to pass first.
        hub.ticks = 201;
        tick_guest_move(&mut hub, &mut world, [0.0, 64.0, 0.0], 1, &mut slab);
        assert!(
            sent_block_updates(&rx).is_empty(),
            "no more than once every 200 ticks"
        );
        // The last move the server resolved came down onto something: it stands on its own.
        {
            let value = true;
            hub.guests.update(0, |g| g.rests_on_ground = value);
        }
        hub.ticks = 500;
        tick_guest_move(&mut hub, &mut world, [0.0, 64.0, 0.0], 1, &mut slab);
        assert!(
            sent_block_updates(&rx).is_empty(),
            "a player the server saw land is not resent the blocks"
        );
        // A client that does not claim the ground is not helped either.
        {
            let value = false;
            hub.guests.update(0, |g| g.rests_on_ground = value);
        }
        hub.ticks = 800;
        tick_guest_move(&mut hub, &mut world, [0.0, 64.0, 0.0], 0, &mut slab);
        assert!(
            sent_block_updates(&rx).is_empty(),
            "only a claim of standing on the ground asks for the blocks below"
        );
        // A box over one block gets that block once (the corners are the same cell).
        hub.ticks = 1100;
        parts_of(&hub, &mut slab, 0)
            .body
            .set_position([0.5, 64.0, 0.5]);
        tick_guest_move(&mut hub, &mut world, [0.5, 64.0, 0.5], 1, &mut slab);
        assert_eq!(
            sent_block_updates(&rx),
            vec![([0, 63, 0], STONE as i32)],
            "one block under a box that sits across a block"
        );
    }

    #[test]
    fn held_network_guests_keep_level_updates_without_including_fake_actors() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        {
            let value = false;
            hub.guests.update(0, |g| g.placed = value);
        }
        {
            let value = true;
            hub.guests.update(0, |g| g.held = value);
        }
        let (mut other, fake_rx, mut other_slab) = hub_with_a_guest();
        let mut fake = other.guests.remove(0, &mut other_slab);
        fake.player = slab.alloc_at([64.5, 64.0, 0.5]);
        fake.kind = super::super::guest::GuestKind::Fake;
        fake.conn = 2;
        fake.uuid = 2;
        fake.entity_id = 2;
        fake.held = true;
        hub.guests.push(fake, &mut slab);
        let level = overworld(&hub);
        assert!(!hub.here(level, &hub.guests[0]));
        assert!(hub.watches(level, &hub.guests[0]));
        assert!(!hub.watches(level, &hub.guests[1]));
        assert_eq!(
            hub.loading_chunks(level, |_| true, &slab)
                .collect::<Vec<_>>(),
            [(0, 0)]
        );
        let packet = C::GameEvent(play::GameEvent {
            event: game_event::IMMEDIATE_RESPAWN,
            param: 1.0,
        });
        hub.broadcast_in_level(hub.row(level).key.id(), &packet);
        hub.broadcast_watching(&packet);
        hub.broadcast(&packet);
        assert_eq!(
            rx.try_iter().count(),
            2,
            "held guests watch but are not placed online players"
        );
        assert_eq!(fake_rx.try_iter().count(), 0);
    }

    #[test]
    fn fake_is_not_advertised_in_player_latency_updates() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let (tx, _fake_rx) = std::sync::mpsc::channel();
        let mut fake = Guest::new(
            slab.alloc_at([32.0, 64.0, 0.0]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Fake".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: String::new(),
                sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                latency: std::sync::Arc::default(),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [32.0, 64.0, 0.0],
            8,
        );
        fake.kind = super::super::guest::GuestKind::Fake;
        fake.placed = true;
        hub.guests.push(fake, &mut slab);
        assert_eq!(hub.online_count(), 1);
        let reply = hub.list_reply(false);
        let Some(Tag::List(args)) = reply.get("with") else {
            panic!("expected list reply arguments");
        };
        assert_eq!(args[0], Tag::Int(1));
        assert_eq!(args[2], display_name(&hub.loop_context, 1, "Bob"));
        hub.guests.update(0, |g| g.sent_chunks.insert((2, 0)));
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        hub.track_level_guests(ctx.level, TrackPhase::Scheduled, None, &mut slab);
        assert!(!hub.guests[0].tracker.is_tracking(2));
        assert!(hub.guests[1].tracker.ids().is_empty());
        {
            let value = false;
            hub.guests.update(0, |g| g.placed = value);
        }
        if let Some(i) = hub.begin_player_join(2, &ctx, &mut slab) {
            hub.send_commands(i, hub.commands_packet(mode_of(&hub, &slab, i).permission));
            hub.finish_player_join(i, &ctx, &mut slab);
        }
        assert!(rx.try_recv().is_err());
        if let Some(i) = hub.begin_player_join(1, &ctx, &mut slab) {
            hub.send_commands(i, hub.commands_packet(mode_of(&hub, &slab, i).permission));
            hub.finish_player_join(i, &ctx, &mut slab);
        }
        let mut saw_list = false;
        while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
            let mut reader = sunrise_protocol::buf::Reader::new(&body);
            let Ok(id) = reader.varint() else { continue };
            if let Ok(C::PlayerInfoUpdate(update)) = C::decode(id, reader.rest()) {
                saw_list = true;
                assert!(update.entries.iter().all(|entry| entry.uuid != 2));
            }
        }
        assert!(saw_list);
        hub.ticks = 601;
        hub.end_tick();
        let crate::lan::Out::Packet(body) =
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
        else {
            panic!("expected player info update");
        };
        let mut reader = sunrise_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let C::PlayerInfoUpdate(update) = C::decode(id, reader.rest()).unwrap() else {
            panic!("expected player info update");
        };
        assert_eq!(update.entries.len(), 1);
        assert_eq!(update.entries[0].uuid, 1);
    }

    /// `LivingEntity.collectEquipmentChanges` walks every `EquipmentSlot`: a
    /// player's body (wire slot 6) and saddle (7) reach the players who see
    /// them, with the hands and armor.
    #[test]
    fn a_players_body_and_saddle_reach_the_players_who_see_them() {
        use sunrise_items::equipment::{BODY, SADDLE};
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let (tx, _ann_rx) = std::sync::mpsc::channel();
        let mut ann = Guest::new(
            slab.alloc_at([4.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ann".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                latency: std::sync::Arc::default(),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [4.5, 64.0, 0.5],
            8,
        );
        ann.placed = true;
        ann.dimension = "minecraft:overworld".into();
        settle_test_body(&mut slab, ann.player);
        let record = slab.record_mut(ann.player).unwrap();
        record.offhand = Some(ItemStack::new("minecraft:shield", 1));
        record.equipment[BODY] = Some(ItemStack::new("minecraft:white_carpet", 1));
        record.equipment[SADDLE] = Some(ItemStack::new("minecraft:saddle", 1));
        hub.guests.push(ann, &mut slab);
        hub.guests.update(0, |g| g.sent_chunks.insert((0, 0)));
        // The test hub syncs no entity type registry.
        hub.entity_types.insert("minecraft:player".into(), 1);
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        hub.track_level_guests(ctx.level, TrackPhase::Scheduled, None, &mut slab);
        assert!(hub.guests[0].tracker.is_tracking(2));
        let slots = queued_play_packets(&rx)
            .filter_map(|packet| match packet {
                C::SetEquipment(p) if p.id == 2 => {
                    Some(p.slots.iter().map(|(slot, _)| *slot).collect::<Vec<_>>())
                }
                _ => None,
            })
            .last();
        assert_eq!(slots, Some(vec![1, 6, 7]));
    }

    fn queued_play_packets(
        rx: &std::sync::mpsc::Receiver<crate::lan::Out>,
    ) -> impl Iterator<Item = C> + '_ {
        use crate::lan::Out;
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            })
            .filter_map(|body| {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().ok()?;
                C::decode(id, reader.rest()).ok()
            })
    }

    /// `handleChatSessionUpdate` shares `chatMessageChain` with chat: a new
    /// session is announced after a message that came before it. With mods
    /// the message waits for the game (`ChatSubmitted`), so the
    /// announcement waits behind it; with nothing held it goes out at once.
    #[test]
    fn a_new_chat_session_waits_behind_chat_the_mods_hold() {
        let (mut hub, rx, _slab) = hub_with_a_guest();
        let update = || play::PlayerInfoUpdate {
            actions: 2,
            entries: vec![play::PlayerInfo {
                uuid: 1,
                ..Default::default()
            }],
        };
        let mut events = Vec::new();
        hub.announce_chat_session(update(), &mut events);
        assert!(events.is_empty());
        assert_eq!(rx.try_iter().count(), 1, "announced at once");

        let mut events = vec![HostEvent::ChatSubmitted {
            message: Box::new(chat::ChatMessage {
                sender: 1,
                index: 0,
                signature: None,
                content: "hi".into(),
                timestamp: 0,
                salt: 0,
                last_seen: Vec::new(),
                unsigned_content: None,
            }),
            bound: Box::new(play::ChatTypeBound {
                chat_type: 0,
                name: sunrise_core::nbt::Tag::String("Bob".into()),
                target: None,
            }),
            name: "Bob".into(),
        }];
        hub.announce_chat_session(update(), &mut events);
        assert_eq!(rx.try_iter().count(), 0, "held behind the chat");
        assert!(matches!(
            events.as_slice(),
            [HostEvent::ChatSubmitted { .. }, HostEvent::ChatSessionStarted(u)] if **u == update()
        ));
    }
    /// The tabs the guest was sent in `ClientboundSelectAdvancementsTabPacket`s, in order.
    fn sent_tabs(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<Option<String>> {
        let mut sent = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::SelectAdvancementsTab(p)) = C::decode(id, r.rest()) {
                sent.push(p.tab);
            }
        }
        sent
    }

    /// A data folder holding two advancements: `minecraft:root`, a root with a display, and
    /// `minecraft:task`, which hangs off it.
    fn advancement_data() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "sunrise-advancement-tab-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let folder = root.join("data").join("minecraft").join("advancement");
        std::fs::create_dir_all(&folder).unwrap();
        // `Advancement.validate`: a visible root has a background, any other advancement none.
        let display = |icon: &str, title: &str, background: &str| {
            format!(
                r#"{{"icon":{{"id":"{icon}"}},"title":"{title}","description":"{title}"{background}}}"#
            )
        };
        std::fs::write(
            folder.join("root.json"),
            format!(
                r#"{{"display":{},"criteria":{{"never":{{"trigger":"minecraft:impossible"}}}}}}"#,
                display(
                    "minecraft:stone",
                    "Root",
                    r#","background":"minecraft:block/stone""#
                )
            ),
        )
        .unwrap();
        std::fs::write(
            folder.join("task.json"),
            format!(
                r#"{{"parent":"minecraft:root","display":{},"criteria":{{"never":{{"trigger":"minecraft:impossible"}}}}}}"#,
                display("minecraft:dirt", "Task", "")
            ),
        )
        .unwrap();
        root
    }

    /// ServerGamePacketListenerImpl.handleSeenAdvancements with PlayerAdvancements.setSelectedTab:
    /// the tab a player opens is kept when it names a root with a display, and the player is told
    /// the tab the server keeps — none for anything else — whenever that changed. A closed screen
    /// says nothing about the tab.
    #[test]
    fn an_advancement_tab_a_guest_opens_is_kept_and_answered() {
        let data = advancement_data();
        let mut sync = SyncData::empty();
        sync.advancements = crate::lan::advancements::ServerAdvancements::load(
            &data,
            &sunrise_world::loot::PackOverlay::NONE,
            Default::default(),
            sunrise_world::loot::default_generation(),
            &crate::advancements::NoSources,
        );
        assert_eq!(
            sync.advancements.selectable("minecraft:root"),
            Some(true),
            "the fixture's root is selectable"
        );
        let (mut hub, rx, mut slab) = hub_with_sync(sync);
        {
            let value = 0;
            hub.guests.update(0, |g| g.load_timeout = value);
        }
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let key = hub.guests[0].player;
        let kept =
            |slab: &crate::lan::TestSlab| slab.record(key).unwrap().data.selected_tab.clone();
        let open = |tab: &str| {
            S::SeenAdvancements(play::SeenAdvancements {
                action: 0,
                tab: Some(tab.to_owned()),
            })
        };
        // The root the client opens is the tab the server keeps now.
        tick_packet(&mut hub, &mut world, open("minecraft:root"), &mut slab);
        assert_eq!(sent_tabs(&rx), vec![Some("minecraft:root".to_owned())]);
        assert_eq!(kept(&slab).as_deref(), Some("minecraft:root"));
        // Opening it again changes nothing, so nothing is sent.
        tick_packet(&mut hub, &mut world, open("minecraft:root"), &mut slab);
        assert!(
            sent_tabs(&rx).is_empty(),
            "an unchanged tab is not sent again"
        );
        // A tab that is not a root takes the selection away, and the client is told so.
        tick_packet(&mut hub, &mut world, open("minecraft:task"), &mut slab);
        assert_eq!(sent_tabs(&rx), vec![None]);
        assert_eq!(kept(&slab), None);
        // The root again, then an id the server has no advancement for: vanilla's
        // `ServerAdvancementManager.get` is null, `setSelectedTab` is not called, and the
        // tab stays.
        tick_packet(&mut hub, &mut world, open("minecraft:root"), &mut slab);
        assert_eq!(sent_tabs(&rx), vec![Some("minecraft:root".to_owned())]);
        tick_packet(&mut hub, &mut world, open("minecraft:nowhere"), &mut slab);
        assert!(sent_tabs(&rx).is_empty(), "an unknown id changes nothing");
        assert_eq!(kept(&slab).as_deref(), Some("minecraft:root"));
        // The closed screen keeps the tab the server has.
        tick_packet(
            &mut hub,
            &mut world,
            S::SeenAdvancements(play::SeenAdvancements {
                action: 1,
                tab: None,
            }),
            &mut slab,
        );
        assert!(sent_tabs(&rx).is_empty(), "a closed screen keeps the tab");
        assert_eq!(kept(&slab).as_deref(), Some("minecraft:root"));
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `handlePlayerCommand` START_RIDING_JUMP (3) and STOP_RIDING_JUMP (4): the
    /// hub used to drop both, so a guest's released jump bar never reached the
    /// mount they ride, and neither did the horse's rear or its jump sound.
    #[test]
    fn a_guests_riding_jump_reaches_the_game() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        // hasClientLoaded: the handlers ignore a player's actions until then.
        {
            let value = 0;
            hub.guests.update(0, |g| g.load_timeout = value);
        }
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let mut ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        for action in [3, 4] {
            hub.guests
                .inbox_mut(0)
                .unwrap()
                .push_back(crate::lan::guest::InboxItem::uncredited(S::PlayerCommand(
                    play::PlayerCommand {
                        id: 1,
                        action,
                        data: 75,
                    },
                )));
            let events = hub.tick(
                &mut ctx,
                &mut slab,
                &crate::store::riding::RidingGraph::new(),
            );
            let reached = events.iter().any(|event| {
                matches!(event, HostEvent::Packet(1, packet) if matches!(&**packet, S::PlayerCommand(c) if c.action == action && c.data == 75))
            });
            assert!(reached, "action {action} reached the game");
        }
    }

    /// The durations of the effect packets the guest was sent.
    fn sent_durations(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<i32> {
        let mut durations = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::UpdateMobEffect(p)) = C::decode(id, r.rest()) {
                durations.push(p.duration);
            }
        }
        durations
    }

    /// The host and port of the transfer packets the guest was sent.
    fn sent_transfers(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<(String, i32)> {
        let mut sent = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::Transfer(p)) = C::decode(id, r.rest()) {
                sent.push((p.host, p.port));
            }
        }
        sent
    }

    /// The relatives of the position packets the guest was sent.
    fn sent_position_relatives(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<i32> {
        let mut sent = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::PlayerPosition(p)) = C::decode(id, r.rest()) {
                sent.push(p.relatives);
            }
        }
        sent
    }

    #[test]
    #[ignore = "daily"]
    fn nether_portal_landing_rotates_the_same_body_and_sends_its_delta() {
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X_ROT, Y_ROT};
        use sunrise_core::geometry::Vec3;
        let relatives = DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA | X_ROT | Y_ROT;
        let motion = crate::test_fixtures::prepared_motion();
        let at = [10.5, 70.0, 10.5];
        for (turn, expected_z) in [(0.0, 0.0), (90.0, 2.0)] {
            let (mut hub, rx, mut slab) = hub_with_a_guest();
            let mut body = Box::new(crate::motion::PlayerMotion::new(&motion, Vec3::ZERO));
            body.velocity = Vec3::new(1.0, 0.25, 0.0);
            let identity = {
                let mut parts = parts_of(&hub, &mut slab, 0);
                parts.body.install(|_| body);
                parts.body.settle(crate::lan::HealthApply::Always);
                if let Some(entity) = parts.body.entity_mut() {
                    let g = &hub.guests[0];
                    entity.init_client_info(g.info.main_hand, g.info.model_customisation);
                }
                *parts.yaw = 15.0;
                *parts.pitch = 24.0;
                *parts.known_movement = Vec3::new(2.0, 0.5, 0.0);
                std::ptr::from_ref(parts.body.into_motion_mut().unwrap())
            };
            hub.guests.update(0, |g| g.landing = true);
            hub.land(0, at, turn, relatives, &mut slab);
            let body = parts_of(&hub, &mut slab, 0).body.into_motion_mut().unwrap();
            assert_eq!(std::ptr::from_ref(body), identity);
            assert_eq!(body.position.components(), at);
            assert_eq!(body.yaw, 15.0 + turn);
            assert_eq!(body.velocity.y, 0.5);
            assert_eq!(body.velocity.z, expected_z);
            if turn == 0.0 {
                assert_eq!(body.velocity.x, 2.0);
            }
            let correction = rx
                .try_iter()
                .find_map(|out| {
                    let crate::lan::Out::Packet(bytes) = out else {
                        return None;
                    };
                    let mut reader = sunrise_protocol::buf::Reader::new(&bytes);
                    let id = reader.varint().unwrap();
                    match C::decode(id, reader.rest()) {
                        Ok(C::PlayerPosition(packet)) => Some(packet),
                        _ => None,
                    }
                })
                .expect("portal position correction");
            assert_eq!(correction.position, at);
            assert_eq!((correction.yaw, correction.pitch), (turn, 0.0));
            assert_eq!(correction.relatives, relatives);
            assert_eq!(correction.delta, [0.0; 3]);
        }
    }

    /// A command's teleport carries its relative axes as the position
    /// packet's DELTA flags (`TeleportCommand.performTeleport` builds them
    /// with `Relative.direction`, and `ServerPlayer.teleport` passes them to
    /// `ClientboundPlayerPositionPacket`): a relative axis keeps its motion
    /// on the client, an absolute axis is a zero change.
    #[test]
    fn a_command_teleport_carries_its_relative_axes() {
        use play::relative::{DELTA_X, DELTA_Z};
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        hub.teleport_command(0, [10.5, 70.0, 10.5], [true, false, true], &mut slab);
        hub.teleport_command(0, [12.5, 70.0, 12.5], [false; 3], &mut slab);
        assert_eq!(sent_position_relatives(&rx), vec![DELTA_X | DELTA_Z, 0]);
    }

    /// `TransferCommand.transfer`: the target's client is sent the play-state
    /// `ClientboundTransferPacket` with the hostname and the port, and nothing
    /// else disconnects it — the client closes and logs in there itself
    /// (`ClientPacketListener.handleTransfer`).
    #[test]
    fn a_transferred_player_is_sent_the_host_and_the_port() {
        let (hub, rx, _slab) = hub_with_a_guest();
        hub.transfer(1, "example.net", 25566);
        assert_eq!(sent_transfers(&rx), vec![("example.net".to_owned(), 25566)]);
        // A connection the hub does not know gets nothing.
        hub.transfer(9, "example.net", 25566);
        assert_eq!(
            sent_transfers(&rx),
            Vec::<(String, i32)>::new(),
            "an unknown connection is not a player of this server"
        );
    }

    /// `/effect give Bob minecraft:speed 30 1` from a dedicated server's
    /// console (#7115). Vanilla runs the console after the players' tick
    /// (`DedicatedServer.tickConnection`) and `ServerPlayer.onEffectAdded`
    /// sends the effect at once: 30 s is 600 ticks, and the tick after, which
    /// counts it down to 599, sends nothing (`LivingEntity.tickEffects` only
    /// refreshes it at a multiple of 600 left). The console syncs right after
    /// its command (`console_command`) for the same packet.
    #[test]
    fn an_effect_synced_after_its_command_is_sent_once_at_its_full_duration() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let key = hub.guests[0].player;
        slab.record_mut(key)
            .unwrap()
            .effects
            .add(EffectInstance::new("speed", 30 * 20, 1));
        // The console's command, then its sync.
        hub.sync_all_effects(&slab);
        // The next tick: the guests' effects count down (`tick_guests`), then
        // the hub syncs them (`tick_level`).
        slab.record_mut(key).unwrap().effects.tick();
        hub.sync_all_effects(&slab);
        slab.record_mut(key).unwrap().effects.tick();
        hub.sync_all_effects(&slab);
        assert_eq!(sent_durations(&rx), vec![600]);
        // Without the sync after the command, the first sync comes after the
        // tick has counted it down: what #7115's transcript shows.
        let (mut late, rx, mut late_slab) = hub_with_a_guest();
        let late_key = late.guests[0].player;
        let late_effects = &mut late_slab.record_mut(late_key).unwrap().effects;
        late_effects.add(EffectInstance::new("speed", 30 * 20, 1));
        late_effects.tick();
        late.sync_all_effects(&late_slab);
        assert_eq!(sent_durations(&rx), vec![599]);
    }

    /// Minecraft.startAttack sends the attack, then the arm swing, and the next client tick
    /// a turn. Vanilla handles both in the tick they came in; the swing starts the attack
    /// strength again, so a swing left for the next tick took a tick off every hit's
    /// charge: a guest's fists, 5 ticks apart, no longer broke a minecart (#7817).
    #[test]
    fn an_attacks_swing_goes_with_it_past_the_move_behind() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        {
            let value = 0;
            hub.guests.update(0, |g| g.load_timeout = value);
        }
        let inbox = hub.guests.inbox_mut(0).unwrap();
        inbox.push_back(crate::lan::guest::InboxItem::uncredited(S::Attack(
            play::Attack { id: 7 },
        )));
        inbox.push_back(crate::lan::guest::InboxItem::uncredited(S::Punch(
            sunrise_protocol::packets::Empty,
        )));
        inbox.push_back(crate::lan::guest::InboxItem::uncredited(S::MovePlayerRot(
            play::MovePlayerRot {
                yaw: 90.0,
                pitch: 0.0,
                flags: 1,
            },
        )));
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let mut ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        let events = drain_ingress(&mut hub, &mut ctx, &mut slab);
        let handled: Vec<&S> = events
            .iter()
            .filter_map(|e| match e {
                HostEvent::Packet(_, p) => Some(&**p),
                _ => None,
            })
            .collect();
        assert!(
            matches!(handled[..], [S::Attack(_), S::Punch(_)]),
            "the game was handed {handled:?}"
        );
        assert!(
            matches!(
                hub.guests[0].inbox.iter().collect::<Vec<_>>()[..],
                [InboxItem::Packet(S::MovePlayerRot(_), _)]
            ),
            "the turn did not wait for the next tick"
        );
    }

    type MovedAfter = (
        Hub,
        crate::lan::TestSlab,
        Vec<S>,
        ([f64; 3], sunrise_core::geometry::Vec3),
    );

    /// Drains guest 0's inbox holding a player action (`action`) and the move
    /// its client sent after it in the same client tick: the packets handed to
    /// the game, and the guest's position and known movement before.
    fn drain_action_then_move(action: i32) -> MovedAfter {
        let action = S::PlayerAction(play::PlayerAction {
            action,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        });
        drain_then_move(action, |_, _| {})
    }

    /// [`drain_action_then_move`] for any packet, with `setup` applied to
    /// the guest first.
    fn drain_then_move(
        first: S,
        setup: impl FnOnce(&mut Guest, crate::lan::ModeParts<'_>),
    ) -> MovedAfter {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let before = {
            let body = view_of(&hub, &slab, 0);
            (body.body.position(), body.known_movement)
        };
        hub.guests.update(0, |guest| {
            guest.load_timeout = 0;
            setup(guest, slab.mode_parts(guest.player).unwrap());
            let inbox = &mut guest.inbox;
            inbox.push_back(crate::lan::guest::InboxItem::uncredited(first));
            inbox.push_back(crate::lan::guest::InboxItem::uncredited(S::MovePlayerPos(
                play::MovePlayerPos {
                    x: before.0[0] + 0.3,
                    y: before.0[1],
                    z: before.0[2],
                    flags: 1,
                },
            )));
        });
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let mut ctx = TickCtx {
            level: overworld(&hub),
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        let handled = drain_ingress(&mut hub, &mut ctx, &mut slab)
            .into_iter()
            .filter_map(|e| match e {
                HostEvent::Packet(_, p) => Some(*p),
                _ => None,
            })
            .collect();
        (hub, slab, handled, before)
    }

    /// #8423: a RELEASE_USE_ITEM shoots from the player's position and known
    /// movement of the last move the server handled; the move the client sent
    /// after it waits for the next tick, as vanilla handles the two in order.
    #[test]
    fn a_release_shoots_before_the_move_behind_it() {
        let (hub, slab, handled, before) = drain_action_then_move(6);
        assert!(
            matches!(handled[..], [S::PlayerAction(_)]),
            "the game was handed {handled:?}"
        );
        assert!(
            matches!(
                hub.guests[0].inbox.iter().collect::<Vec<_>>()[..],
                [InboxItem::Packet(S::MovePlayerPos(_), _)]
            ),
            "the move did not wait for the next tick"
        );
        let body = slab.body_view(hub.guests[0].player).unwrap();
        assert_eq!(
            (body.body.position(), body.known_movement),
            before,
            "the shot's position"
        );
    }

    /// A STAB's move runs in the same tick: held for the next one, the jump it
    /// carries came a tick after the Lunge's impulse (lunge_motion).
    #[test]
    fn a_stab_keeps_the_move_behind_it_in_its_tick() {
        let (hub, slab, handled, before) = drain_action_then_move(8);
        assert!(
            matches!(handled[..], [S::PlayerAction(_)]),
            "the game was handed {handled:?}"
        );
        let g = &hub.guests[0];
        assert!(g.inbox.is_empty(), "the move waited for the next tick");
        let at = slab.body_view(g.player).unwrap().body.position();
        assert_eq!(at[0], before.0[0] + 0.3, "the move was not handled");
    }

    /// STOP_SLEEPING goes to the game, which wakes the guest after the mods
    /// hear it (`player_bed_leave`); the move the client sent after it waits
    /// for the next tick, so it never runs while the guest still sleeps.
    #[test]
    fn a_move_after_leave_bed_waits_for_the_wake() {
        let leave = S::PlayerCommand(play::PlayerCommand {
            id: 0,
            action: 0,
            data: 0,
        });
        let (hub, slab, handled, before) = drain_then_move(leave, |_, mode| {
            *mode.sleeping = Some([5, 64, 5]);
        });
        assert!(
            matches!(
                handled[..],
                [S::PlayerCommand(play::PlayerCommand { action: 0, .. })]
            ),
            "the game was handed {handled:?}"
        );
        let g = &hub.guests[0];
        assert!(
            matches!(
                g.inbox.iter().collect::<Vec<_>>()[..],
                [InboxItem::Packet(S::MovePlayerPos(_), _)]
            ),
            "the move did not wait for the wake"
        );
        assert_eq!(
            mode_of(&hub, &slab, 0).sleeping,
            Some([5, 64, 5]),
            "the hub woke the guest"
        );
        let body = slab.body_view(g.player).unwrap();
        assert_eq!(
            (body.body.position(), body.known_movement),
            before,
            "the move ran in bed"
        );
    }

    /// `getMaximumFlyingTicks`: 80 ticks at normal gravity, ceil(80 * 0.08 /
    /// gravity) where it is weaker, and never a kick without gravity.
    #[test]
    fn maximum_flying_ticks_follow_gravity() {
        assert_eq!(maximum_flying_ticks(0.08), 80);
        assert_eq!(maximum_flying_ticks(0.16), 80);
        assert_eq!(maximum_flying_ticks(0.04), 160);
        assert_eq!(maximum_flying_ticks(0.03), 214);
        assert_eq!(maximum_flying_ticks(0.0), i32::MAX);
        assert_eq!(maximum_flying_ticks(1.0E-6), i32::MAX);
    }

    fn textures(value: &str) -> sunrise_core::profile::AccountProperty {
        sunrise_core::profile::AccountProperty {
            name: "textures".into(),
            value: value.into(),
            signature: Some("c2lnbmVk".into()),
        }
    }

    /// The owner is listed with the account's skin once the fetch answered,
    /// with none before (no wait) or when it failed; other players keep the
    /// properties they logged in with, and none of the owner's.
    #[test]
    fn the_owner_is_listed_with_the_accounts_skin_once_fetched() {
        let (answer, fetched) = std::sync::mpsc::channel();
        let profile = super::super::OwnerProfile::new(move || fetched.recv().unwrap_or_default());
        let start = std::time::Instant::now();
        assert!(listed_properties(&[], true, Some(&profile)).is_empty());
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        answer.send(vec![textures("owner")]).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while listed_properties(&[], true, Some(&profile)).is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the fetch never landed"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            listed_properties(&[], true, Some(&profile)),
            vec![textures("owner")]
        );
        // A guest: its own properties (online mode), or none (offline mode).
        assert_eq!(
            listed_properties(&[textures("guest")], false, Some(&profile)),
            vec![textures("guest")]
        );
        assert!(listed_properties(&[], false, Some(&profile)).is_empty());
        // No signed-in account (no fetch): as before.
        assert!(listed_properties(&[], true, None).is_empty());
        let failed = super::super::OwnerProfile::new(Vec::new);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while failed.properties.get().is_none() {
            let _ = failed.properties();
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(listed_properties(&[], true, Some(&failed)).is_empty());
    }

    /// `MinecraftServer.onGameRuleChanged`: setting `limited_crafting` updates the hub's state
    /// and broadcasts `ClientboundGameEventPacket` (event 12) with 1.0 (on) or 0.0 (off) to guests.
    #[test]
    fn set_limited_crafting_broadcasts_game_event() {
        let (mut hub, rx, _slab) = hub_with_a_guest();
        assert!(!hub.limited_crafting);

        // Setting to true broadcasts game event 12 with param 1.0
        hub.set_limited_crafting(true);
        assert!(hub.limited_crafting);

        let out = rx.try_recv().expect("packet should be sent to guest");
        let body = match out {
            crate::lan::Out::Packet(b) => b,
            _ => panic!("expected Out::Packet"),
        };
        let mut reader = sunrise_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let packet = play::Clientbound::decode(id, &body[reader.position()..]).unwrap();
        match packet {
            play::Clientbound::GameEvent(p) => {
                assert_eq!(p.event, game_event::LIMITED_CRAFTING);
                assert_eq!(p.param, 1.0);
            }
            other => panic!("expected GameEvent, got {other:?}"),
        }

        // Setting to the same state should not broadcast another packet
        hub.set_limited_crafting(true);
        assert!(rx.try_recv().is_err());

        // Setting to false broadcasts game event 12 with param 0.0
        hub.set_limited_crafting(false);
        assert!(!hub.limited_crafting);

        let out = rx.try_recv().expect("packet should be sent to guest");
        let body = match out {
            crate::lan::Out::Packet(b) => b,
            _ => panic!("expected Out::Packet"),
        };
        let mut reader = sunrise_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let packet = play::Clientbound::decode(id, &body[reader.position()..]).unwrap();
        match packet {
            play::Clientbound::GameEvent(p) => {
                assert_eq!(p.event, game_event::LIMITED_CRAFTING);
                assert_eq!(p.param, 0.0);
            }
            other => panic!("expected GameEvent, got {other:?}"),
        }
    }

    /// Listens to `chunk_watch`, so the hub records the watch trio.
    struct Watcher;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Watcher {
        fn chunk_watch(&self, _: &mut dyn mod_api::ServerHost, _: &mut mod_api::ChunkWatchEvent) {}
    }

    /// The hub's chunk step for its one guest, as many batches as the level holds.
    fn send_chunks(hub: &mut Hub, world: &mut World, slab: &mut crate::lan::TestSlab) {
        let level = hub
            .level_of(&hub.guests[0].dimension)
            .expect("guest level registered");
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level,
            game_time: 0,
            sea_level: 63,
            world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        for _ in 0..3 {
            hub.ticks += 10;
            {
                let value = 0;
                hub.guests.update(0, |g| g.unacknowledged = value);
            }
            hub.update_chunks(&ctx, slab);
        }
    }

    /// The kit cases (`lan/hub/chunk_send_cases.json`): scripts with a controlled readiness schedule,
    /// each with the packets 26.3's own PlayerChunkSender and ChunkMap send for it, as
    /// tools/test_chunk_send_kit_parity.py checks against the jar's classes. The hub sends the same,
    /// line for line.
    #[test]
    fn the_kit_cases_send_what_26_3_sends() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("hub/chunk_send_cases.json")).unwrap();
        assert!(!cases.is_empty());
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            let want: Vec<&str> = case["vanilla"]
                .as_array()
                .unwrap_or_else(|| panic!("{name}: no vanilla lines (tools/test_chunk_send_kit_parity.py --write-cases)"))
                .iter()
                .map(|line| line.as_str().unwrap())
                .collect();
            assert_eq!(kit_case(&case["script"]), want, "{name}");
        }
    }

    /// One kit script through the hub, its lines as the oracle prints them: per tick, "tick N", then
    /// each centre, batch start, chunk, batch size and forget sent. A tick: the chunks that stop being
    /// ready (they unload) and those that become ready (they come in lit), the packets in order (an
    /// acknowledgement, a move, a chunk ready mid-tick), then the chunk pass.
    fn kit_case(script: &serde_json::Value) -> Vec<String> {
        let key =
            |v: &serde_json::Value| (v[0].as_i64().unwrap() as i32, v[1].as_i64().unwrap() as i32);
        let list = |v: &serde_json::Value| v.as_array().cloned().unwrap_or_default();
        let lit = |world: &mut World, (x, z): (i32, i32)| {
            let mut chunk = crate::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        };
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let r = script["view_distance"].as_i64().unwrap() as i32;
        let memory = script["memory"].as_bool().unwrap();
        hub.guests.update(0, |g| {
            g.view_distance = r;
            g.center = None;
            g.tracked_view = None;
            if memory {
                g.set_address(crate::lan::conn::MEMORY_ADDRESS);
            }
        });
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        for k in list(&script["ready"]) {
            lit(&mut world, key(&k));
        }
        world.chunks.track_send_ready(true);
        let at = |hub: &mut Hub, slab: &mut crate::lan::TestSlab, (x, z): (i32, i32)| {
            let mut body = parts_of(hub, slab, 0).body;
            let y = body.view().position()[1];
            body.set_position([f64::from(x) * 16.0 + 8.0, y, f64::from(z) * 16.0 + 8.0]);
        };
        while rx.try_recv().is_ok() {}
        hub.ticks = hub.guests[0].placed_at + 2;
        let level = overworld(&hub);
        let mut out = Vec::new();
        for (t, tick) in list(&script["ticks"]).iter().enumerate() {
            out.push(format!("tick {t}"));
            if t == 0 {
                at(&mut hub, &mut slab, key(&script["join"]));
                hub.follow_view(level, 0, &world, None, None, &mut slab);
            }
            for k in list(&tick["unready"]) {
                world.chunks.remove(&key(&k));
            }
            for k in list(&tick["ready"]) {
                lit(&mut world, key(&k));
            }
            for packet in list(&tick["packets"]) {
                if let Some(rate) = packet.get("ack") {
                    let rate = rate.as_f64().unwrap() as f32;
                    hub.guests.update(0, |g| g.chunk_batch_received(rate));
                } else if let Some(k) = packet.get("ready") {
                    lit(&mut world, key(k));
                } else {
                    at(&mut hub, &mut slab, key(&packet["move"]));
                    hub.follow_view(level, 0, &world, None, None, &mut slab);
                }
            }
            kit_chunk_pass(&mut hub, &mut world, &mut slab);
            hub.ticks += 1;
            while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                match C::decode(id, reader.rest()) {
                    Ok(C::SetChunkCacheCenter(p)) => out.push(format!("center {} {}", p.x, p.z)),
                    Ok(C::ChunkBatchStart(_)) => out.push("start".into()),
                    Ok(C::LevelChunkWithLight(p)) => out.push(format!("chunk {} {}", p.x, p.z)),
                    Ok(C::ChunkBatchFinished(p)) => out.push(format!("batch {}", p.size)),
                    Ok(C::ForgetLevelChunk(p)) => {
                        out.push(format!("forget {} {}", p.pos[0], p.pos[1]))
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// One chunk pass of the hub (`update_chunks`) on `world`, no generation running.
    fn kit_chunk_pass(hub: &mut Hub, world: &mut World, slab: &mut crate::lan::TestSlab) {
        chunk_pass_with(hub, world, None, slab);
    }

    /// [`kit_chunk_pass`] with the level's ticket levels `ticking` (None ticks everywhere).
    fn chunk_pass_with(
        hub: &mut Hub,
        world: &mut World,
        ticking: Option<crate::ticket_levels::Levels>,
        slab: &mut crate::lan::TestSlab,
    ) {
        let level = overworld(hub);
        chunk_pass_in(hub, level, world, ticking, slab);
    }

    fn chunk_pass_in(
        hub: &mut Hub,
        level: HubLevelId,
        world: &mut World,
        ticking: Option<crate::ticket_levels::Levels>,
        slab: &mut crate::lan::TestSlab,
    ) {
        let mut next_entity = 100;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level,
            game_time: 0,
            sea_level: 63,
            world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking,
        };
        hub.update_chunks(&ctx, slab);
    }

    /// The ticket levels `rebuild_chunk_tickets` gives a level whose players stand at `players`
    /// (none: only held arrivals, which it doesn't count), at a server's view and simulation
    /// distance of 10, which a guest's radius-2 view lies well inside.
    fn ticket_levels(players: &[(i32, i32)]) -> crate::ticket_levels::Levels {
        let mut tickets = crate::ticket_levels::ChunkTickets::default();
        tickets.update(Some(crate::ticket_levels::Sources {
            players: players.to_vec(),
            view_distance: 10,
            simulation_distance: 10,
            ..Default::default()
        }));
        tickets.levels()
    }

    /// The chunks a guest was sent, from its channel.
    fn sent_chunks(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        while let Ok(o) = rx.try_recv() {
            let bodies = match o {
                crate::lan::Out::Packet(b) => vec![b],
                crate::lan::Out::Packets(bs) => bs,
                _ => Vec::new(),
            };
            for body in bodies {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                if let Ok(C::LevelChunkWithLight(p)) = C::decode(id, reader.rest()) {
                    out.push((p.x, p.z));
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// A held arrival holds no ticket yet (`rebuild_chunk_tickets` takes the placed players), so
    /// its view's lit columns are full but don't tick: they go to it all the same, as they did
    /// while it waited before. A placed guest in the same place is sent none of them until they
    /// tick.
    #[test]
    fn a_held_arrival_is_sent_its_views_full_columns() {
        let view: Vec<(i32, i32)> = (-3..=3)
            .flat_map(|x| (-3..=3).map(move |z| (x, z)))
            .filter(|&(x, z)| tracked(0, 0, 2, x, z))
            .collect();
        for held in [true, false] {
            let (mut hub, rx, mut slab) = hub_with_a_guest();
            hub.ticks = hub.guests[0].placed_at + 2;
            move_to_xz(&hub, &mut slab, 0, [8.0, 8.0]);
            hub.guests.update(0, |g| {
                (g.held, g.placed) = (held, !held);
                g.view_distance = 2;
                g.center = None;
                g.tracked_view = None;
                g.chunks_per_tick = 64.0;
                g.max_unacknowledged = 10;
            });
            let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
            lit_columns(&mut world, view.iter().copied());
            while rx.try_recv().is_ok() {}
            chunk_pass_with(&mut hub, &mut world, Some(ticket_levels(&[])), &mut slab);
            let sent = sent_chunks(&rx);
            if held {
                let mut want = view.clone();
                want.sort_unstable();
                assert_eq!(sent, want, "the held arrival's whole view");
            } else {
                assert_eq!(
                    sent,
                    Vec::<(i32, i32)>::new(),
                    "a placed guest's view waits to tick"
                );
            }
        }
    }

    /// A held column joins with the column that was its last FULL neighbour, in the order the
    /// columns came in lit (`ChunkMap.prepareTickingChunk`'s range future completes with its last
    /// neighbour), not in key order. (0, 0) waits for (1, 0), (3, 0) for (2, 0), and (2, 0), lit
    /// in this poll, for (1, 0), lit after it.
    #[test]
    fn held_columns_join_when_their_last_neighbour_comes_in() {
        let lit: crate::fast_hash::FxHashSet<(i32, i32)> = (-1..=4)
            .flat_map(|x| (-1..=1).map(move |z| (x, z)))
            .collect();
        let stands = |key: (i32, i32), later: &dyn Fn((i32, i32)) -> bool| {
            if !lit.contains(&key) || later(key) {
                Readiness::NotYet
            } else if square(key.0, key.1).all(|n| lit.contains(&n) && !later(n)) {
                Readiness::Ready
            } else {
                Readiness::Held
            }
        };
        let mut waiting = crate::fast_hash::FxHashMap::default();
        waiting.insert((0, 0), Readiness::Held);
        waiting.insert((3, 0), Readiness::Held);
        let mut became = Vec::new();
        arrivals(
            &mut waiting,
            &mut became,
            &[(-1, 0), (2, 0), (1, 0)],
            None,
            stands,
        );
        let ready: Vec<_> = became
            .iter()
            .filter(|&&(_, r)| r == Readiness::Ready)
            .map(|&(key, _)| key)
            .collect();
        assert_eq!(ready, [(3, 0), (1, 0), (0, 0), (2, 0)]);
        // (-1, 0) is missing (-2, 0): it waits.
        assert_eq!(
            waiting.into_iter().collect::<Vec<_>>(),
            [((-1, 0), Readiness::Held)]
        );
    }

    /// A tracked level's poll, asking only what changed, moves what asking every waiter moves.
    #[test]
    fn asking_only_what_changed_matches_asking_every_waiter() {
        use std::cell::RefCell;
        let lit = RefCell::new(crate::fast_hash::FxHashSet::<(i32, i32)>::default());
        let ticking = RefCell::new(crate::fast_hash::FxHashSet::<(i32, i32)>::default());
        let stands = |key: (i32, i32), later: &dyn Fn((i32, i32)) -> bool| {
            let (lit, ticking) = (lit.borrow(), ticking.borrow());
            if !lit.contains(&key) || later(key) {
                Readiness::NotYet
            } else if !square(key.0, key.1).all(|n| lit.contains(&n) && !later(n)) {
                Readiness::Held
            } else if ticking.contains(&key) {
                Readiness::Ready
            } else {
                Readiness::Loaded
            }
        };
        let keys: Vec<(i32, i32)> = (0..24).flat_map(|x| (0..24).map(move |z| (x, z))).collect();
        let scrambled = |salt: usize| -> Vec<(i32, i32)> {
            (0..keys.len())
                .map(|i| keys[(i * 7 + salt) % keys.len()])
                .collect()
        };
        let mut fast = Waiters::default();
        fast.track(true);
        let mut full = Waiters::default();
        let mut inputs = PollInputs {
            members: 1,
            protos: None,
            tickets: Some(1),
        };
        let mut fast_polls = 0;
        let mut poll =
            |events: &[(i32, i32)], inputs: PollInputs, fast: &mut Waiters, full: &mut Waiters| {
                let only = fast.tracked && fast.asked == Some(inputs);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                fast.poll(&mut a, events, inputs, stands);
                full.poll(&mut b, events, inputs, stands);
                assert_eq!(a, b, "the same columns, in the same order");
                let sorted = |w: &Waiters| {
                    let mut v: Vec<_> = w.stand.iter().map(|(&k, &r)| (k, r)).collect();
                    v.sort_unstable_by_key(|&(k, _)| k);
                    v
                };
                assert_eq!(
                    sorted(&*fast),
                    sorted(&*full),
                    "the same waiters, standing alike"
                );
                fast_polls += usize::from(only);
            };
        let light = |batch: &[(i32, i32)]| -> Vec<(i32, i32)> {
            let mut lit = lit.borrow_mut();
            batch.iter().copied().filter(|&k| lit.insert(k)).collect()
        };
        ticking
            .borrow_mut()
            .extend(keys.iter().copied().filter(|&(x, _)| x < 12));
        for round in 0..6 {
            for &key in &scrambled(round * 5)[..40] {
                fast.wait(key);
                full.wait(key);
            }
            let events = light(&scrambled(0)[round * 80..round * 80 + 80]);
            poll(&events, inputs, &mut fast, &mut full);
            poll(&[], inputs, &mut fast, &mut full);
        }
        let gone: Vec<_> = scrambled(3)[..30].to_vec();
        lit.borrow_mut().retain(|k| !gone.contains(k));
        inputs.members += 1;
        poll(&[], inputs, &mut fast, &mut full);
        poll(&[], inputs, &mut fast, &mut full);
        ticking
            .borrow_mut()
            .extend(keys.iter().copied().filter(|&(x, _)| x < 18));
        inputs.tickets = Some(2);
        poll(&[], inputs, &mut fast, &mut full);
        for &key in &keys {
            fast.wait(key);
            full.wait(key);
        }
        let events = light(&scrambled(11));
        poll(&events, inputs, &mut fast, &mut full);
        poll(&[], inputs, &mut fast, &mut full);
        for &key in &keys {
            fast.wait(key);
            full.wait(key);
        }
        poll(&[], inputs, &mut fast, &mut full);
        assert!(fast_polls >= 10, "most polls asked only what changed");
    }

    /// A tracked level's poll asks the waiters an event or a changed input can move, not all.
    #[test]
    fn repeated_polls_ask_only_what_changed() {
        let asked = std::cell::Cell::new(0_usize);
        let stands = |key: (i32, i32), later: &dyn Fn((i32, i32)) -> bool| {
            asked.set(asked.get() + 1);
            if later(key) {
                Readiness::NotYet
            } else {
                Readiness::Held
            }
        };
        let mut waiting = Waiters::default();
        waiting.track(true);
        for x in 0..100 {
            for z in 0..100 {
                waiting.wait((x * 3, z * 3));
            }
        }
        let inputs = PollInputs {
            members: 1,
            protos: None,
            tickets: Some(1),
        };
        let mut became = Vec::new();
        let mut poll = |events: &[(i32, i32)], inputs: PollInputs| {
            asked.set(0);
            waiting.poll(&mut became, events, inputs, stands);
            asked.get()
        };
        assert_eq!(
            poll(&[], inputs),
            10_000,
            "the first poll asks every waiter"
        );
        for _ in 0..100 {
            assert_eq!(poll(&[], inputs), 0, "nothing changed: nothing is asked");
        }
        assert_eq!(
            poll(&[(1, 1)], inputs),
            2,
            "a lit column and the one waiter beside it"
        );
        let tickets = PollInputs {
            tickets: Some(2),
            ..inputs
        };
        assert_eq!(
            poll(&[], tickets),
            10_001,
            "new ticket levels ask every waiter"
        );
        assert!(became.is_empty());
    }

    /// A generator that makes every column: a proto chunk, decorated on request, finished into a
    /// level chunk (as `tests/forced_chunks.rs`'s).
    struct Plain;

    /// A column under generation, and whether it has its features.
    struct Column {
        x: i32,
        z: i32,
        decorated: bool,
    }

    impl sunrise_level::chunk_streamer::ChunkGenerator for Plain {
        type Worker = ();
        fn worker(&self) {}
        fn proto(
            &self,
            _: &mut (),
            x: i32,
            z: i32,
        ) -> std::result::Result<sunrise_level::chunk_streamer::Proto, String> {
            Ok(Box::new(Column {
                x,
                z,
                decorated: false,
            }))
        }
        fn decorates(&self) -> bool {
            true
        }
        fn decorate(&self, _: &mut (), region: &mut [sunrise_level::chunk_streamer::Proto; 9]) {
            region[4].downcast_mut::<Column>().unwrap().decorated = true;
        }
        fn is_decorated(&self, proto: &sunrise_level::chunk_streamer::Proto) -> bool {
            proto.downcast_ref::<Column>().is_some_and(|c| c.decorated)
        }
        fn finish(&self, proto: sunrise_level::chunk_streamer::Proto) -> crate::chunk::Chunk {
            let column = *proto.downcast::<Column>().unwrap();
            crate::chunk::Chunk::empty(column.x, column.z)
        }
        fn light_view(
            &self,
            proto: &sunrise_level::chunk_streamer::Proto,
        ) -> Option<crate::chunk::Chunk> {
            let column = proto.downcast_ref::<Column>()?;
            Some(crate::chunk::Chunk::empty(column.x, column.z))
        }
        fn non_air_sections(
            &self,
            proto: &sunrise_level::chunk_streamer::Proto,
        ) -> Option<crate::section_mask::SectionMask> {
            proto.downcast_ref::<Column>()?;
            Some(crate::section_mask::SectionMask::single(4))
        }
    }

    /// `ChunkMap.prepareTickingChunk` waits for a ticking chunk's 3×3 at FULL: every neighbour of a
    /// chunk at a ticking level is at FULL's level or lower. A forced chunk at (40, -40) leaves its
    /// second ring lit and its third a decorated proto chunk. A player at (39, -40) with view
    /// distance 2 and simulation distance 1 makes (42, -40), on that ring, tick (level 32), while
    /// the ticket levels, mapped only to the ticking levels (no ticket hooks recording), stop short
    /// of (43, -40) on the third, whose level is FULL's: the column waits for it as a lit column.
    /// Without the player's ticket the column isn't ticking, and the proto chunk past FULL's level
    /// stands for its neighbour, as it does for a column an area keeps past the view.
    #[test]
    #[ignore = "daily"]
    fn a_ticking_column_waits_for_full_neighbours_past_the_ticket_map() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let root = crate::prepared_test_root::prepared_root(&[]);
        let source = sunrise_assets::resource_source::ResourceRoot::directory(root.clone());
        let assets = Arc::new(sunrise_level::assets::Assets::load(&root).unwrap());
        let facts = sunrise_items::blocks::BlockFacts::load(&root, assets.registry).unwrap();
        let context = Arc::new(sunrise_level::chunk_streamer::ChunkWorkerContext {
            light: Arc::new(
                sunrise_level::light::LightTables::load(&root, assets.registry, &facts).unwrap(),
            ),
            biomes: Arc::new(sunrise_level::biome::Biomes::load(&source).unwrap()),
            assets,
        });
        let mut streaming =
            sunrise_level::chunk_streamer::ChunkStreamer::new(Arc::new(Plain), context, 2);
        streaming.center = (0, 0);
        streaming.radius = 2;
        streaming.forced.insert((40, -40));
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut quiet = 0;
        while quiet < 20 {
            assert!(Instant::now() < deadline, "streaming never settled");
            let before = world.chunks.len();
            let _ = streaming.update(&mut world);
            std::thread::sleep(Duration::from_millis(5));
            let idle = !streaming.busy() && before == world.chunks.len();
            quiet = if idle { quiet + 1 } else { 0 };
        }
        let (column, past) = ((42, -40), (43, -40));
        assert!(world.chunks.get(&column).is_some_and(|c| c.lit));
        assert!(streaming.proto_sections(past.0, past.1).is_some());
        let levels = |players: Vec<(i32, i32)>| {
            let mut tickets = crate::ticket_levels::ChunkTickets::default();
            tickets.update(Some(crate::ticket_levels::Sources {
                players,
                view_distance: 2,
                simulation_distance: 1,
                forced: vec![(40, -40)],
                ..Default::default()
            }));
            tickets.levels()
        };
        let with_player = levels(vec![(39, -40)]);
        assert!(with_player.loaded_ticking(column.0, column.1));
        assert!(!with_player.loaded_full(past.0, past.1));
        assert_eq!(
            readiness(&world, Some(&streaming), Some(&with_player), column),
            Readiness::Held
        );
        let forced_only = levels(Vec::new());
        assert!(!forced_only.loaded_ticking(column.0, column.1));
        assert_eq!(
            readiness(&world, Some(&streaming), Some(&forced_only), column),
            Readiness::Loaded
        );
    }

    /// Each level keeps its own readiness waiters (`HubLevel::held`): a poll of another level, where
    /// nothing stands at those coordinates, doesn't drop them, and once their ticket ticks they
    /// go to the guest that waits for them, without a new column event.
    #[test]
    fn a_waiter_survives_another_levels_poll() {
        let view: Vec<(i32, i32)> = (-3..=3)
            .flat_map(|x| (-3..=3).map(move |z| (x, z)))
            .filter(|&(x, z)| tracked(0, 0, 2, x, z))
            .collect();
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let overworld_id = overworld(&hub);
        let nether_id = hub.register_level(sunrise_core::level_key::LevelKey::NETHER);
        hub.ticks = hub.guests[0].placed_at + 2;
        move_to_xz(&hub, &mut slab, 0, [8.0, 8.0]);
        hub.guests.update(0, |g| {
            g.view_distance = 2;
            g.center = None;
            g.tracked_view = None;
            g.chunks_per_tick = 64.0;
            g.max_unacknowledged = 10;
        });
        let mut overworld = World::new(sunrise_world::registry::BlockStateId(0), 0);
        lit_columns(&mut overworld, view.iter().copied());
        while rx.try_recv().is_ok() {}
        // Lit, but no ticket ticks there yet: they wait.
        chunk_pass_in(
            &mut hub,
            overworld_id,
            &mut overworld,
            Some(ticket_levels(&[])),
            &mut slab,
        );
        assert_eq!(sent_chunks(&rx), Vec::<(i32, i32)>::new());
        // The Nether's pass, with nothing at those coordinates.
        let mut nether = World::new(sunrise_world::registry::BlockStateId(0), 0);
        nether.chunks.track_send_ready(true);
        chunk_pass_in(&mut hub, nether_id, &mut nether, None, &mut slab);
        // Back in the overworld, the player's ticket now ticks there.
        hub.ticks += 1;
        chunk_pass_in(
            &mut hub,
            overworld_id,
            &mut overworld,
            Some(ticket_levels(&[(0, 0)])),
            &mut slab,
        );
        let mut want = view.clone();
        want.sort_unstable();
        assert_eq!(sent_chunks(&rx), want, "every waiter goes once it ticks");
    }

    /// The recorded `(kind, dimension, chunk)`s since the last call, sorted
    /// within each kind's run.
    fn watches(
        hub: &mut Hub,
    ) -> Vec<(super::super::chunk_watch::ChunkWatchKind, String, [i32; 2])> {
        hub.chunk_watches
            .take()
            .into_iter()
            .flat_map(|run| {
                run.watches.into_iter().map(move |w| {
                    assert_eq!((w.uuid, w.entity_id), (1, 1));
                    (w.kind, run.dimension.clone(), w.chunk)
                })
            })
            .collect()
    }

    /// With no mod listening, a registered passage (`record_for_passages`) makes the hub
    /// record the chunks it sends from then on, for the passages the game sends with them.
    #[test]
    fn a_passage_makes_the_hub_record_the_chunks_it_sends() {
        use super::super::chunk_watch::ChunkWatchKind::{Sent, Watch};
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let mut world = floor_at(1);
        {
            let value = 2;
            hub.guests.update(0, |g| g.view_distance = value);
        }
        hub.chunk_watches.record_for_passages();
        send_chunks(&mut hub, &mut world, &mut slab);
        let mut got = watches(&mut hub);
        got.sort_by_key(|(k, _, c)| (*k as u8, *c));
        let overworld = "minecraft:overworld".to_string();
        let four = [[-1, -1], [-1, 0], [0, -1], [0, 0]];
        let expected: Vec<_> = [Watch, Sent]
            .into_iter()
            .flat_map(|kind| four.map(|c| (kind, overworld.clone(), c)))
            .collect();
        assert_eq!(got, expected);
    }

    /// `ChunkWatchEvent`: each near chunk sent is watched then sent, once;
    /// leaving the view, changing level and disconnecting unwatch it, in the
    /// level it was watched in. Nothing is recorded while no mod listens.
    #[test]
    fn the_watch_trio_follows_each_sent_chunk() {
        use super::super::chunk_watch::ChunkWatchKind::{Sent, Unwatch, Watch};
        let overworld = || "minecraft:overworld".to_string();
        let four = [[-1, -1], [-1, 0], [0, -1], [0, 0]];
        let run = |kind, dimension: &str| -> Vec<_> {
            four.iter()
                .map(|&c| (kind, dimension.to_string(), c))
                .collect()
        };
        let sorted = |mut v: Vec<_>| {
            v.sort_by_key(|(k, _, c): &(_, String, [i32; 2])| (*k as u8, *c));
            v
        };

        // No listener: chunks go out, nothing is recorded or kept.
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let mut world = floor_at(1);
        {
            let value = 2;
            hub.guests.update(0, |g| g.view_distance = value);
        }
        send_chunks(&mut hub, &mut world, &mut slab);
        assert_eq!(hub.guests[0].sent_chunks.len(), 4);
        assert!(hub.chunk_watches.is_empty() && hub.guests[0].watched.is_empty());

        let mods = vec![mod_api::ModEntry::new("watch", Box::new(Watcher))].into();
        mod_platform::testing::with_mods(mods, || {
            let (mut hub, _rx, mut slab) = hub_with_a_guest();
            {
                let value = 2;
                hub.guests.update(0, |g| g.view_distance = value);
            }
            send_chunks(&mut hub, &mut world, &mut slab);
            let got = watches(&mut hub);
            // The batch's watches come before its sends.
            assert_eq!(sorted(got[..4].to_vec()), run(Watch, &overworld()));
            assert_eq!(sorted(got[4..].to_vec()), run(Sent, &overworld()));
            // A chunk crossing that leaves the four behind.
            parts_of(&hub, &mut slab, 0)
                .body
                .set_position([400.5, 64.0, 0.5]);
            send_chunks(&mut hub, &mut world, &mut slab);
            assert_eq!(sorted(watches(&mut hub)), run(Unwatch, &overworld()));
            assert!(hub.guests[0].watched.is_empty());
            // Back, then through a portal: unwatched in the level left, in
            // vanilla's view order.
            parts_of(&hub, &mut slab, 0)
                .body
                .set_position([0.5, 64.0, 0.5]);
            send_chunks(&mut hub, &mut world, &mut slab);
            assert_eq!(watches(&mut hub).len(), 8);
            let nether = hub.register_level(sunrise_core::level_key::LevelKey::NETHER);
            let mut next_entity = 100;
            let border = crate::worldborder::WorldBorder::default();
            let ctx = TickCtx {
                level: nether,
                game_time: 0,
                sea_level: 63,
                world: &mut world,
                next_entity: &mut next_entity,
                spawn: [0.5, 64.0, 0.5],
                spawn_angle: [0.0; 2],
                spawn_dimension: "minecraft:overworld",
                difficulty: 2,
                difficulty_locked: false,
                clock_rate: 1.0,
                tick_rate: 20.0,
                tick_frozen: false,
                tick_steps: Default::default(),
                collision: None,
                border: &border,
                streaming: None,
                ticking: None,
            };
            let change = hub.begin_level_change(0, [0.5, 64.0, 0.5], 0.0, None, 0, &ctx, &mut slab);
            hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
            hub.finish_level_change(0, change, true, &ctx, &mut slab);
            // The nether's chunks: the level left and the new one are a run
            // each, which names its level once.
            send_chunks(&mut hub, &mut world, &mut slab);
            let runs = hub.chunk_watches.take();
            let levels: Vec<_> = runs
                .iter()
                .map(|r| (r.dimension.as_str(), r.watches.len()))
                .collect();
            assert_eq!(
                levels,
                [("minecraft:overworld", 4), ("minecraft:the_nether", 8)]
            );
            let left: Vec<_> = runs[0]
                .watches
                .iter()
                .map(|w| (w.kind, overworld(), w.chunk))
                .collect();
            assert_eq!(left, run(Unwatch, &overworld()));
            // Then a disconnect.
            let _ = hub.remove_guest(0, "bye", &mut slab);
            assert_eq!(watches(&mut hub), run(Unwatch, "minecraft:the_nether"));
        });
    }

    /// `ChunkTrackingView.isWithinDistance(0, 0, r, x, z, true)` as 26.3 writes it (`bufferRange`
    /// 2, the neighbours' buffer): the chunks a view of radius `r` around the origin tracks.
    fn vanilla_tracks(r: i32, x: i32, z: i32) -> bool {
        let dx = i64::from((x.abs() - 2).max(0));
        let dz = i64::from((z.abs() - 2).max(0));
        dx * dx + dz * dz < i64::from(r) * i64::from(r)
    }

    /// The ForgetLevelChunk packets a guest was sent, in order.
    fn forgotten(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        while let Ok(crate::lan::Out::Packet(body)) = rx.try_recv() {
            let mut reader = sunrise_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(C::ForgetLevelChunk(packet)) = C::decode(id, reader.rest()) {
                out.push((packet.pos[0], packet.pos[1]));
            }
        }
        out
    }

    /// Lit columns at `keys`, inserted in that order into a world that keeps its send readiness.
    fn lit_columns(world: &mut World, keys: impl IntoIterator<Item = (i32, i32)>) {
        world.chunks.track_send_ready(true);
        for (x, z) in keys {
            let mut chunk = crate::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
    }

    /// `PlayerChunkSender.dropChunk`: a chunk that leaves the view while still pending leaves
    /// silently; one never sent because it was never ready is forgotten all the same, as is one
    /// that was sent.
    #[test]
    fn leaving_chunks_are_forgotten_unless_still_pending() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let r = hub.guests[0].view_distance;
        let (sent, pending, never) = ((r, 0), (0, r), (-r, 0));
        hub.guests.update(0, |g| {
            g.center = Some((0, 0));
            g.tracked_view = Some(((0, 0), r));
            g.sent_chunks.insert(sent);
            g.pending_chunks.insert(&pack(pending));
        });
        // Far enough that none of the three is in the new view.
        move_to_xz(&hub, &mut slab, 0, [16.0 * (4 * r) as f64 + 8.0, 8.0]);
        while rx.try_recv().is_ok() {}
        let level = overworld(&hub);
        hub.update_view(level, 0, Some(&|_| Readiness::NotYet), &mut slab);
        // The views' squares don't meet: every chunk of the old view leaves, by x then z, each
        // forgotten but the pending one.
        let mut expected = Vec::new();
        for x in -r - 1..=r + 1 {
            for z in -r - 1..=r + 1 {
                if vanilla_tracks(r, x, z) && (x, z) != pending {
                    expected.push((x, z));
                }
            }
        }
        assert!(expected.contains(&sent) && expected.contains(&never));
        assert_eq!(forgotten(&rx), expected);
        let g = &hub.guests[0];
        assert!(g.pending_chunks.is_empty() && g.sent_chunks.is_empty());
    }

    /// A chunk in the view that becomes ready in the tick it leaves it: vanilla makes it pending
    /// between ticks, against the view the player had, before the tick's move, so the move drops
    /// it silently (`PlayerChunkSender.dropChunk`) and it is never sent.
    #[test]
    fn a_chunk_ready_in_the_tick_it_leaves_the_view_drops_silently() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let r = hub.guests[0].view_distance;
        let became_ready = (-r, 0);
        hub.guests.update(0, |g| {
            g.center = Some((0, 0));
            g.tracked_view = Some(((0, 0), r));
        });
        // Far enough that nothing of the old view is in the new one.
        move_to_xz(&hub, &mut slab, 0, [16.0 * (4 * r) as f64 + 8.0, 8.0]);
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        lit_columns(&mut world, [became_ready]);
        while rx.try_recv().is_ok() {}
        let level = overworld(&hub);
        hub.poll_ready(level, &world, None, None);
        assert!(hub.guests[0].pending_chunks.contains(&pack(became_ready)));
        hub.update_view(
            level,
            0,
            Some(&|key| readiness(&world, None, None, key)),
            &mut slab,
        );
        // Every chunk of the old view leaves, by x then z, forgotten (never sent included), but
        // the one that became ready: it was pending.
        let mut expected = Vec::new();
        for x in -r - 1..=r + 1 {
            for z in -r - 1..=r + 1 {
                if vanilla_tracks(r, x, z) && (x, z) != became_ready {
                    expected.push((x, z));
                }
            }
        }
        assert_eq!(forgotten(&rx), expected);
        let g = &hub.guests[0];
        assert!(g.pending_chunks.is_empty() && g.sent_chunks.is_empty());
    }

    /// `ChunkMap.onChunkReadyToSend` adds each chunk to the pending set when it becomes ready, so
    /// the set's order (the order equally near chunks go out in) follows readiness, not the
    /// order the chunks entered the view: (-1, -1) and (1, 1) take the same slot of an empty
    /// 32-slot table, so the one ready first comes first.
    #[test]
    fn pending_chunks_follow_the_order_they_became_ready() {
        for (first, second) in [((1, 1), (-1, -1)), ((-1, -1), (1, 1))] {
            let (mut hub, _rx, mut slab) = hub_with_a_guest();
            let r = hub.guests[0].view_distance;
            move_to_xz(&hub, &mut slab, 0, [8.0, 8.0]);
            hub.guests.update(0, |g| g.center = None);
            // Both enter the view while nothing is ready.
            let level = overworld(&hub);
            hub.update_view(level, 0, Some(&|_| Readiness::NotYet), &mut slab);
            assert_eq!(hub.guests[0].tracked_view, Some(((0, 0), r)));
            let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
            lit_columns(&mut world, [first]);
            lit_columns(&mut world, [second]);
            hub.poll_ready(level, &world, None, None);
            let order: Vec<_> = hub.guests[0].pending_chunks.stream().map(unpack).collect();
            assert_eq!(order, vec![first, second]);
        }
    }

    /// `PlayerChunkSender.collectChunksToSend` on a memory connection (single player's own
    /// window): every pending chunk goes in each batch, before `PlayerLoaded`, after it and on a
    /// respawn, where a socket guest's batch is capped at `chunks_per_tick` (64). A pending chunk
    /// not ready to send now (`getChunkToSend` null: here a column back unlit) is not sent and
    /// stays pending, and the gates that send nothing still do.
    #[test]
    fn memory_connection_takes_every_pending_chunk() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        hub.ticks = 3;
        hub.guests.update(0, |g| {
            g.chunks_per_tick = 64.0;
            g.batch_quota = 0.0;
            g.set_address(crate::lan::conn::MEMORY_ADDRESS);
            g.loaded = false;
        });
        // 80 pending lit columns (no generation running: lit is ready), and a pending one back unlit.
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        lit_columns(
            &mut world,
            (-1..=5).flat_map(|z| (-1..=16).map(move |x| (x, z))),
        );
        let mut dark = crate::chunk::Chunk::empty(100, 100);
        dark.lit = false;
        world.chunks.insert((100, 100), std::sync::Arc::new(dark));
        assert!(!send_ready(&world, None, None, (100, 100)));
        hub.guests.update(0, |g| {
            g.pending_chunks.insert(&pack((100, 100)));
            for i in 0..80 {
                g.pending_chunks.insert(&pack((i % 16, i / 16)));
            }
        });
        let sizes = |hub: &mut Hub, slab: &mut crate::lan::TestSlab| {
            hub.next_batch(0, &world, None, None, slab)
                .map(|batch| batch.len())
        };

        assert_eq!(
            sizes(&mut hub, &mut slab),
            Some(80),
            "the first view in one batch"
        );
        assert!(
            hub.guests[0].pending_chunks.contains(&pack((100, 100))),
            "the unlit one waits"
        );
        hub.guests.update(0, |g| g.loaded = true);
        assert_eq!(
            sizes(&mut hub, &mut slab),
            Some(80),
            "PlayerLoaded changes nothing"
        );
        hub.guests.update(0, |g| g.loading = true);
        assert_eq!(sizes(&mut hub, &mut slab), Some(80), "nor does a respawn");

        hub.guests.update(0, |g| {
            g.set_address("127.0.0.1:25565".parse().unwrap());
            g.batch_quota = 0.0;
        });
        assert_eq!(
            sizes(&mut hub, &mut slab),
            Some(64),
            "a socket guest keeps the quota"
        );

        hub.guests.update(0, |g| {
            g.set_address(crate::lan::conn::MEMORY_ADDRESS);
            for i in 70..80 {
                g.pending_chunks.remove(&pack((i % 16, i / 16)));
            }
        });
        assert_eq!(sizes(&mut hub, &mut slab), Some(70));

        hub.guests
            .update(0, |g| g.unacknowledged = g.max_unacknowledged);
        assert_eq!(
            sizes(&mut hub, &mut slab),
            None,
            "too many batches still waiting sends nothing"
        );
        hub.guests.update(0, |g| g.unacknowledged = 0);
        hub.ticks = hub.guests[0].placed_at + 1;
        assert_eq!(
            sizes(&mut hub, &mut slab),
            None,
            "the tick after placement still waits"
        );
        hub.ticks = 3;
        hub.guests.update(0, |g| g.pending_chunks.remove_all());
        assert_eq!(
            sizes(&mut hub, &mut slab),
            None,
            "nothing pending sends nothing"
        );
    }
    /// `ServerGamePacketListenerImpl.handleAcceptTeleportPacket`: an accept whose id is
    /// the last teleport's (`awaitingTeleport`) while none is awaited any more
    /// (`awaitingPositionFromClient` is null) disconnects with
    /// `multiplayer.disconnect.invalid_player_movement`; an accept of any other id is
    /// ignored, and the first accept of the awaited one moves the player as before.
    #[test]
    fn a_second_accept_of_the_same_teleport_disconnects() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let mut world = floor_at(0);
        let accept = |id: i32| {
            S::AcceptTeleportation(play::AcceptTeleportation {
                id,
                x: 5.0,
                y: 70.0,
                z: 5.0,
                yaw: 0.0,
                pitch: 0.0,
            })
        };
        hub.teleport(0, Some([5.0, 70.0, 5.0]), &mut slab);
        let id = hub.guests[0].teleport_counter;
        assert!(hub.guests[0].awaiting_teleport.is_some());
        // An id nobody sent is ignored while one is awaited.
        tick_packet(&mut hub, &mut world, accept(id + 1), &mut slab);
        assert!(hub.guests[0].awaiting_teleport.is_some());
        assert!(hub.guests[0].left_reason.is_empty());
        // The awaited one is accepted once.
        tick_packet(&mut hub, &mut world, accept(id), &mut slab);
        assert!(hub.guests[0].awaiting_teleport.is_none());
        assert!(hub.guests[0].left_reason.is_empty());
        // Another id with nothing awaited is ignored.
        tick_packet(&mut hub, &mut world, accept(id + 1), &mut slab);
        assert!(hub.guests[0].left_reason.is_empty());
        // The same id again, with nothing awaited: disconnected.
        tick_packet(&mut hub, &mut world, accept(id), &mut slab);
        assert!(!hub.guests[0].left_reason.is_empty());
    }
    /// A guest's `/tp`: `ServerGamePacketListenerImpl.teleport` does not call `ServerChunkCache.move`,
    /// so its tickets stay at the chunk it left (also over a second teleport) until the client's
    /// ack of the teleport (`handleAcceptTeleportPacket` -> `handlePlayerPositionChange`) moves them.
    /// A camera change moves them at once (`ServerPlayer.setCamera`), also back to the player.
    #[test]
    fn a_teleported_guests_tickets_stay_where_it_left_until_the_teleport_is_acked() {
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let mut world = floor_at(0);
        let left = hub.guests[0].chunk(view_of(&hub, &slab, 0));
        hub.teleport(0, Some([104.5, 70.0, 8.5]), &mut slab);
        assert_eq!(hub.guests[0].ticket_chunk(view_of(&hub, &slab, 0)), left);
        hub.teleport(0, Some([200.5, 70.0, 8.5]), &mut slab);
        let body = view_of(&hub, &slab, 0);
        assert_eq!(
            (hub.guests[0].chunk(body), hub.guests[0].ticket_chunk(body)),
            ((12, 0), left)
        );
        let id = hub.guests[0].teleport_counter;
        tick_packet(
            &mut hub,
            &mut world,
            S::AcceptTeleportation(play::AcceptTeleportation {
                id,
                x: 200.5,
                y: 70.0,
                z: 8.5,
                yaw: 0.0,
                pitch: 0.0,
            }),
            &mut slab,
        );
        assert_eq!(hub.guests[0].ticket_chunk(view_of(&hub, &slab, 0)), (12, 0));
        // `guest_set_camera`: watching, the teleport to the camera, the tickets released.
        parts_of(&hub, &mut slab, 0).presence.watching = true;
        hub.teleport(0, Some([8.5, 70.0, 8.5]), &mut slab);
        hub.guests.update(0, |g| g.release_tickets());
        parts_of(&hub, &mut slab, 0).presence.watching = false;
        assert_eq!(hub.guests[0].ticket_chunk(view_of(&hub, &slab, 0)), left);
    }

    #[test]
    fn sync_container_data_above_255_and_signed_short_boundary() {
        use std::collections::BTreeMap;
        use sunrise_protocol::{
            buf::Reader,
            packets::play::{Clientbound, ContainerSetData},
        };

        static MENU_TYPE: crate::containers::ModMenuType = crate::containers::ModMenuType {
            id: "test:wide",
            owner: "test",
            slots: 0,
            player_inventory: false,
            player_equipment: false,
            data_slots: usize::MAX,
            owned_slots: None,
            results: Vec::new(),
            inputs: Vec::new(),
            links: None,
            crafting: None,
        };
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let pos = (0, 64, 0);
        let max_wire_index = usize::from(i16::MAX as u16);
        let mut data = vec![0i32; 65_537];
        data[0] = 11;
        data[300] = 22;
        data[max_wire_index] = 33;
        data[max_wire_index + 1] = 44;
        data[65_536] = 55;
        world.block_entities.insert(
            pos,
            crate::containers::BlockEntity::Mod(Box::new(crate::containers::ModBlockEntity::new(
                "test:machine".into(),
                crate::containers::ModBlockEntityFields {
                    data,
                    ..Default::default()
                },
            ))),
        );
        hub.guests.update(0, |g| {
            g.menu = Some(super::super::menu::Menu {
                window: 1,
                active_chest: None,
                kind: 2,
                pos: Some(pos),
                slots: super::super::menu::Slots::Block(pos),
                size: 0,
                state: 0,
                sent: Vec::new(),
                drag: None,
                sent_data: Vec::new(),
                reported_unsent_data_len: None,
                blockless_data: Vec::new(),

                mod_type: Some(&MENU_TYPE),
                registry_id: MENU_TYPE.id.into(),
                craft: None,
                links: Vec::new(),
                opening_item: None,
                asks_still_valid: false,
                block_openers: crate::lan::menu::Slots::Block(pos).block_openers(&world, Some(pos)),
                opener_block: None,
                removed: false,
                slot_changed_seen: None,
            });
        });
        let drain_data =
            |rx: &std::sync::mpsc::Receiver<crate::lan::Out>| -> Vec<ContainerSetData> {
                rx.try_iter()
                    .flat_map(|out| match out {
                        crate::lan::Out::Packet(body) => vec![body],
                        crate::lan::Out::Packets(bodies) => bodies,
                        _ => Vec::new(),
                    })
                    .filter_map(|body| {
                        let mut reader = Reader::new(&body);
                        let id = reader.varint().unwrap();
                        match Clientbound::decode(id, reader.rest()).unwrap() {
                            Clientbound::ContainerSetData(packet) => Some(packet),
                            _ => None,
                        }
                    })
                    .collect()
            };

        // The declaration is larger than any Vec can hold; it is not used as a capacity.
        let level = overworld(&hub);
        hub.sync_containers(level, &world, &mut slab);
        let packets = drain_data(&rx);
        let mut by_id = BTreeMap::new();
        for packet in packets {
            assert_eq!(packet.container, 1);
            assert!(packet.id >= 0, "negative wire id {}", packet.id);
            assert!(
                by_id.insert(packet.id, packet.value).is_none(),
                "duplicate wire id {}",
                packet.id
            );
        }
        assert_eq!(by_id.len(), max_wire_index + 1);
        assert_eq!(by_id.get(&0), Some(&11));
        assert_eq!(by_id.get(&300), Some(&22));
        assert_eq!(by_id.get(&i16::MAX), Some(&33));

        // Unchanged sync emits no data packets.
        hub.sync_containers(level, &world, &mut slab);
        assert!(drain_data(&rx).is_empty());

        // Changing a representable slot above 255 sends only that slot; changing an
        // unrepresentable index does not alias slot 0.
        if let Some(crate::containers::BlockEntity::Mod(entity)) =
            world.block_entities.get_mut(&pos)
        {
            entity.data[300] = 222;
            entity.data[65_536] = 555;
        }
        hub.sync_containers(level, &world, &mut slab);
        let updates = drain_data(&rx);
        assert_eq!(updates.len(), 1);
        assert_eq!(
            (updates[0].container, updates[0].id, updates[0].value),
            (1, 300, 222)
        );

        let Some(crate::containers::BlockEntity::Mod(entity)) = world.block_entities.get_mut(&pos)
        else {
            panic!("missing menu block entity");
        };
        entity.data.truncate(301);
        hub.sync_containers(level, &world, &mut slab);
        let updates = drain_data(&rx);
        assert_eq!(updates.len(), 1);
        assert_eq!((updates[0].id, updates[0].value), (i16::MAX, 0));
    }

    #[test]
    fn tracked_player_initial_attachments_arrive_inside_pairing_bundle() {
        assert_player_initial_sync(false);
    }

    #[test]
    fn a_held_viewer_gets_pairing_attachments_and_their_removal_before_placement() {
        assert_player_initial_sync(true);
    }

    fn assert_player_initial_sync(held: bool) {
        crate::lan::entity::with_synced_tags(&["test:badge"], || player_initial_sync(held));
    }

    fn player_initial_sync(held: bool) {
        use sunrise_core::nbt::Tag;
        use sunrise_mod_runtime::attachments::{AttachmentSync, Holder};
        use sunrise_protocol::{
            attachment_sync,
            payload_negotiation::{Control, Negotiation},
        };

        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:entity_type".to_string(),
            sunrise_protocol::registry::Ids::from_names(vec!["minecraft:player".to_string()]),
        );
        let (mut hub, bob_rx, mut slab) = hub_with_sync(sync);
        hub.sync_attachments = true;

        // Guest 0 (Bob, entity 1, uuid 1) holds a synced player attachment.
        let bob = hub.guests.update(0, |g| {
            g.sent_chunks.insert((0, 0));
            g.player
        });
        settle_test_body(&mut slab, bob);
        slab.record_mut(bob)
            .unwrap()
            .attachments
            .apply_sync(AttachmentSync {
                namespace: "test".into(),
                name: "badge".into(),
                value: Some([("n".into(), Tag::Int(9))].into()),
            });

        // Guest 1 negotiated attachment sync. A proxy-handoff guest can pair while held.
        let local = crate::raw_payloads::Local::capture(crate::raw_payloads::Side::Server).unwrap();
        let mut neg = Negotiation::new(local.manifest.clone());
        neg.receive(Control::Offer(local.manifest.clone())).unwrap();
        let accepted = neg.accepted().unwrap().to_vec();
        let transport = crate::raw_payloads::Transport::new(
            local,
            crate::raw_payloads::Side::Server,
            crate::lan::PAYLOAD_RECORD_OVERHEAD,
        );
        transport.accept(&accepted).unwrap();
        transport.finish_configuration().unwrap();
        let (ann_sender, ann_queued) =
            crate::lan::PlayerSender::payload_executor_test_sender(transport);
        let mut ann = Guest::new(
            slab.alloc_at([2.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ann".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "sunrise".into(),
                sender: ann_sender,
                latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [2.5, 64.0, 0.5],
            8,
        );
        ann.placed = !held;
        ann.held = held;
        ann.dimension = "minecraft:overworld".into();
        ann.sent_chunks.insert((0, 0));
        hub.guests.push(ann, &mut slab);

        let level = overworld(&hub);
        let mut world = floor_at(0);
        let border = crate::worldborder::WorldBorder::default();
        let mut next_entity = 10;
        let ctx = TickCtx {
            level,
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        hub.track_level_guests(ctx.level, TrackPhase::Scheduled, None, &mut slab);
        assert!(hub.guests[1].tracker.is_tracking(1));
        if held {
            assert!(!hub.guests[0].tracker.is_tracking(2));
            assert!(
                !queued_play_packets(&bob_rx).any(|p| matches!(p, C::AddEntity(e) if e.id == 2))
            );
        }

        let packets: Vec<play::Clientbound> = ann_queued()
            .into_iter()
            .map(|body| {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                play::Clientbound::decode(id, reader.rest()).unwrap()
            })
            .collect();
        let close = packets
            .iter()
            .skip(1)
            .position(|p| matches!(p, play::Clientbound::BundleDelimiter(_)))
            .map(|at| at + 2);
        assert!(
            matches!(packets.first(), Some(play::Clientbound::BundleDelimiter(_)))
                && close.is_some(),
            "expected player pairing wrapped in BundleDelimiter: {packets:?}"
        );
        let (bundle, after) = packets.split_at(close.unwrap());
        // ServerEntity.sendChanges at tickCount 0 follows the pairing: a zero move (tickCount % 60 == 0), then the dirty data.
        assert!(
            matches!(
                after,
                [
                    play::Clientbound::MoveEntityPos(m),
                    play::Clientbound::SetEntityData(d),
                ] if m.0.id == 1
                    && m.0.delta == Some(play::VecDelta::Linear([0, 0, 0]))
                    && d.id == 1
            ),
            "expected the first sendChanges after the pairing bundle: {packets:?}"
        );
        assert!(
            bundle
                .iter()
                .any(|p| matches!(p, play::Clientbound::AddEntity(a) if a.id == 1)),
            "expected AddEntity for tracked player: {packets:?}"
        );
        let syncs: Vec<_> = bundle
            .iter()
            .filter_map(|p| match p {
                play::Clientbound::CustomPayload(c) if c.channel == attachment_sync::CHANNEL => {
                    Some(attachment_sync::decode(&c.data).unwrap())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            syncs.len(),
            1,
            "expected one bundled player attachment sync"
        );
        assert_eq!(syncs[0].holder, Holder::Player(1));
        assert!(syncs[0].replace);
        assert_eq!(syncs[0].changes.len(), 1);
        assert_eq!(syncs[0].changes[0].name, JavaString::from("badge"));
        assert_eq!(
            syncs[0].changes[0].value,
            Some([("n".into(), Tag::Int(9))].into())
        );
        assert!(
            !hub.attachment_snapshots
                .iter()
                .any(|s| s.player == 2 && s.holder == Holder::Player(1)),
            "must not queue a duplicate post-pair Holder::Player snapshot"
        );
        if held {
            use crate::raw_payloads::Endpoint;
            use mod_api::{PayloadBytes, PayloadId};
            use sunrise_mod_runtime::attachments::Attachments;

            let mut replica = Attachments::default();
            replica.apply_sync(syncs[0].changes[0].clone());
            let removal = AttachmentSync {
                namespace: "test".into(),
                name: "badge".into(),
                value: None,
            };
            slab.record_mut(hub.guests[0].player)
                .unwrap()
                .attachments
                .apply_sync(removal.clone());
            let holder = Holder::Player(1);
            let delta = attachment_sync::Message {
                holder,
                replace: false,
                changes: vec![removal],
            };
            for sender in hub.attachment_recipients(level, holder) {
                let epoch = sender.payload_transport().epoch().unwrap();
                let prepared = Endpoint::server(sender)
                    .prepare(
                        &epoch,
                        &PayloadId(attachment_sync::CHANNEL.into()),
                        PayloadBytes(attachment_sync::encode(&delta).unwrap()),
                    )
                    .unwrap();
                epoch.with_active(|| prepared.publish()).unwrap().unwrap();
            }
            assert!(!hub.guests[1].placed);
            let queued = ann_queued();
            assert_eq!(
                queued.len(),
                packets.len() + 1,
                "deliver the removal while held"
            );
            let mut r = sunrise_protocol::buf::Reader::new(queued.last().unwrap());
            let id = r.varint().unwrap();
            let C::CustomPayload(payload) = C::decode(id, r.rest()).unwrap() else {
                panic!("expected an attachment payload");
            };
            assert_eq!(payload.channel, attachment_sync::CHANNEL);
            let received = attachment_sync::decode(&payload.data).unwrap();
            assert_eq!(received, delta);
            for change in received.changes {
                replica.apply_sync(change);
            }
            hub.place_arrival(1, false, &mut slab);
            assert!(
                hub.guests[1].tracker.is_tracking(1),
                "placement keeps the existing pair"
            );
            assert!(
                replica.entry("test", "badge").unwrap().is_none(),
                "no stale badge after placement"
            );
        }
    }

    #[test]
    fn spawn_info_preserves_previous_game_mode_across_dimension_changes() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let conn = hub.guests[0].conn;
        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        mode_parts_of(&hub, &mut slab, 0).set_mode(GameMode::Creative);
        hub.set_game_mode(conn, 2, &world, None, &mut slab);
        hub.set_game_mode(conn, 3, &world, None, &mut slab);
        assert_eq!(
            mode_of(&hub, &slab, 0).previous_mode,
            Some(GameMode::Adventure)
        );
        while rx.try_recv().is_ok() {}
        let ow = overworld(&hub);
        let nether = hub.register_level(sunrise_core::level_key::LevelKey::NETHER);
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            level: nether,
            game_time: 0,
            sea_level: 63,
            world: &mut world,
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
            ticking: None,
        };
        assert_eq!(
            hub.spawn_info(ow, 0, 0, 63, &slab).previous_game_type,
            Some(2)
        );
        let change = hub.begin_level_change(0, [10.5, 64.0, 10.5], 0.0, None, 0, &ctx, &mut slab);
        hub.send_commands(0, hub.commands_packet(mode_of(&hub, &slab, 0).permission));
        hub.finish_level_change(0, change, false, &ctx, &mut slab);
        let mut respawn_prev = None;
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            if let Ok(C::Respawn(respawn)) = C::decode(id, r.rest()) {
                respawn_prev = Some((respawn.spawn.game_type, respawn.spawn.previous_game_type));
            }
        }
        assert_eq!(respawn_prev, Some((3, Some(2))));
    }

    #[test]
    fn set_game_mode_publishes_vanilla_packet_order_and_skips_no_op() {
        let (mut hub, first, mut slab) = hub_with_a_guest();
        let (tx, second) = std::sync::mpsc::channel();
        let mut other = Guest::new(
            slab.alloc_at([0.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ada".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 64.0, 0.5],
            8,
        );
        other.placed = true;
        other.dimension = "minecraft:overworld".into();
        hub.guests.push(other, &mut slab);
        let conn = hub.guests[0].conn;
        let uuid = hub.guests[0].uuid;
        let world = World::new(sunrise_world::registry::BlockStateId(0), 0);

        let drain_kinds = |rx: &std::sync::mpsc::Receiver<crate::lan::Out>| {
            let mut kinds = Vec::new();
            while let Ok(out) = rx.try_recv() {
                let crate::lan::Out::Packet(body) = out else {
                    continue;
                };
                let mut r = sunrise_protocol::buf::Reader::new(&body);
                let id = r.varint().unwrap();
                match C::decode(id, r.rest()).unwrap() {
                    C::PlayerAbilities(p) => kinds.push(format!("abilities:{:#x}", p.flags)),
                    C::PlayerInfoUpdate(p) => {
                        assert_eq!(p.actions, 4);
                        assert_eq!(p.entries.len(), 1);
                        assert_eq!(p.entries[0].uuid, uuid);
                        kinds.push(format!("player_info:{:?}", p.entries[0].game_mode));
                    }
                    C::GameEvent(p) => kinds.push(format!("game_event:{}:{}", p.event, p.param)),
                    other => kinds.push(format!("other:{other:?}")),
                }
            }
            kinds
        };

        hub.set_game_mode(conn, 3, &world, None, &mut slab);
        assert_eq!(
            drain_kinds(&first),
            [
                "abilities:0x7",
                "player_info:Some(3)",
                "game_event:3:3",
                "abilities:0x7",
            ]
        );
        assert_eq!(drain_kinds(&second), ["player_info:Some(3)"]);

        // Same-mode call leaves custom abilities alone and sends no packets.
        {
            let mode = mode_parts_of(&hub, &mut slab, 0);
            mode.abilities.flying = false;
            mode.abilities.flying_speed = 0.25;
        }
        hub.set_game_mode(conn, 3, &world, None, &mut slab);
        let abilities = mode_of(&hub, &slab, 0).abilities;
        assert!(!abilities.flying);
        assert_eq!(abilities.flying_speed, 0.25);
        assert!(drain_kinds(&first).is_empty());
        assert!(drain_kinds(&second).is_empty());
    }

    #[test]
    fn applied_mode_change_keeps_later_ability_override_and_publishes_it_last() {
        let (mut hub, rx, mut slab) = hub_with_a_guest();
        let conn = hub.guests[0].conn;
        let world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let entry = PlayerAbilities::for_mode(0);
        let mut overridden = PlayerAbilities::for_mode(1);
        overridden.instabuild = false;
        {
            let mut mode = mode_parts_of(&hub, &mut slab, 0);
            mode.set_mode(GameMode::Creative);
            *mode.abilities = overridden;
        }
        while rx.try_recv().is_ok() {}
        assert!(hub.apply_game_mode_transition(
            conn,
            (GameMode::Survival, entry),
            GameMode::Creative,
            &world,
            None,
            &mut slab
        ));
        let mut kinds = Vec::new();
        while let Ok(out) = rx.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut r = sunrise_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            match C::decode(id, r.rest()).unwrap() {
                C::PlayerAbilities(p) => kinds.push(format!("abilities:{:#x}", p.flags)),
                C::PlayerInfoUpdate(p) => {
                    kinds.push(format!("player_info:{:?}", p.entries[0].game_mode));
                }
                C::GameEvent(p) => kinds.push(format!("game_event:{}:{}", p.event, p.param)),
                other => kinds.push(format!("other:{other:?}")),
            }
        }
        assert_eq!(
            kinds,
            [
                "abilities:0xd",
                "player_info:Some(1)",
                "game_event:3:1",
                "abilities:0xd",
                "abilities:0x5",
            ]
        );
        let kept = mode_of(&hub, &slab, 0);
        assert_eq!(kept.mode, GameMode::Creative);
        assert_eq!(kept.abilities, overridden);
    }

    #[test]
    fn unregistered_level_of_is_none_and_register_level_refreshes_in_place() {
        use sunrise_core::level_key::LevelKey;
        let (mut hub, _rx, _slab) = hub_with_a_guest();
        assert_eq!(hub.level_of("minecraft:the_nether"), None);
        let ow = overworld(&hub);
        assert_eq!(hub.row(ow).key, LevelKey::OVERWORLD);
        let nether = hub.register_level(LevelKey::NETHER);
        assert_ne!(ow, nether);
        assert_eq!(hub.level_of("minecraft:the_nether"), Some(nether));
        let custom = crate::chunk::LevelShape {
            height: 128,
            ..crate::chunk::LevelShape::NETHER
        };
        hub.config.levels.nether = custom;
        assert_eq!(hub.register_level(LevelKey::NETHER), nether);
        assert_eq!(hub.row(nether).shape(), custom);
    }

    #[test]
    fn sync_world_sends_each_levels_own_clock_independently() {
        use sunrise_core::level_key::LevelKey;
        let mut sync = SyncData::empty();
        sync.dynamic.registries.insert(
            "minecraft:world_clock".into(),
            ["minecraft:overworld", "demo:nether_clock"]
                .into_iter()
                .map(|name| (name.into(), Some(Tag::End)))
                .collect(),
        );
        let (mut hub, ow_rx, mut slab) = hub_with_sync(sync);
        let ow = overworld(&hub);
        let nether = hub.register_level(LevelKey::NETHER);
        let (tx, ne_rx) = std::sync::mpsc::channel();
        let mut ann = Guest::new(
            slab.alloc_at([0.5, 64.0, 0.5]),
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ann".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 64.0, 0.5],
            8,
        );
        ann.placed = true;
        ann.dimension = "minecraft:the_nether".into();
        hub.guests.push(ann, &mut slab);

        let layout =
            sunrise_world::clock_layout::ClockLayout::new([Box::from("demo:nether_clock")]);
        let nether_clock = layout.resolve("demo:nether_clock").unwrap();
        let publish = |hub: &mut Hub, epoch: u64, nether_total: i64| {
            let key = clock_sync::ClockSyncKey {
                hub: hub.identity(),
                world: 1,
                layout: layout.id(),
                clocks: epoch,
                advance_time: false,
                wire: hub.sync_generation(),
            };
            hub.publish_clocks(key, &layout, |id| {
                if id == sunrise_world::clock_layout::ClockId::OVERWORLD {
                    (100, 0.0, 0.0)
                } else if id == nether_clock {
                    (nether_total, 0.0, 0.0)
                } else {
                    (0, 0.0, 0.0)
                }
            })
            .unwrap();
        };
        publish(&mut hub, 1, 500);
        hub.bind_level_clock(ow, None).unwrap();
        hub.bind_level_clock(nether, Some(nether_clock)).unwrap();

        let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        let border = crate::worldborder::WorldBorder::default();
        let mut next_entity = 10;
        let mut sync_once = |hub: &mut Hub, level: HubLevelId, world: &mut World| {
            let ctx = TickCtx {
                level,
                game_time: 1,
                sea_level: 63,
                world,
                next_entity: &mut next_entity,
                spawn: [0.5, 64.0, 0.5],
                spawn_angle: [0.0; 2],
                spawn_dimension: "minecraft:overworld",
                difficulty: 2,
                difficulty_locked: false,
                clock_rate: 0.0,
                tick_rate: 20.0,
                tick_frozen: true,
                tick_steps: Default::default(),
                collision: None,
                border: &border,
                streaming: None,
                ticking: None,
            };
            hub.sync_world(&ctx);
        };
        hub.ticks = 1;
        sync_once(&mut hub, ow, &mut world);
        sync_once(&mut hub, nether, &mut world);
        let _ = queued_play_packets(&ow_rx).count();
        let _ = queued_play_packets(&ne_rx).count();

        // Jump only the Nether's custom clock while ticks are frozen and broadcast full clock state.
        hub.ticks = 2;
        publish(&mut hub, 2, 1_500);
        hub.broadcast_clock_change(1, 1);
        sync_once(&mut hub, ow, &mut world);
        sync_once(&mut hub, nether, &mut world);

        let ow_times: Vec<_> = queued_play_packets(&ow_rx)
            .filter_map(|p| match p {
                C::SetTime(t) => Some(t.clocks),
                _ => None,
            })
            .collect();
        let ne_times: Vec<_> = queued_play_packets(&ne_rx)
            .filter_map(|p| match p {
                C::SetTime(t) => Some(t.clocks),
                _ => None,
            })
            .collect();
        assert!(!ow_times.is_empty());
        assert_eq!(ne_times.len(), 1);
        assert_eq!(ne_times[0].len(), 2);
        assert!(ne_times[0].iter().any(|clock| clock.total_ticks == 1_500));
        assert!(ne_times[0].iter().any(|clock| clock.total_ticks == 100));
    }

    #[test]
    fn send_arrival_state_recenter_keeps_other_level_rows_unchanged() {
        use sunrise_core::level_key::LevelKey;
        let (mut hub, _rx, mut slab) = hub_with_a_guest();
        let ow = overworld(&hub);
        let nether = hub.register_level(LevelKey::NETHER);
        hub.levels[ow].held.wait((9, 9));
        hub.guests.update(0, |g| {
            g.placed = false;
            g.held = true;
            g.dimension = "minecraft:the_nether".into();
            g.center = Some((0, 0));
            g.tracked_view = Some(((0, 0), 2));
            g.view_distance = 2;
        });
        move_to_xz(&hub, &mut slab, 0, [64.5, 8.5]);
        let mut nether_world = World::new(sunrise_world::registry::BlockStateId(0), 0);
        lit_columns(&mut nether_world, [(4, 0)]);
        let now = LevelNow {
            dimension: "minecraft:the_nether",
            world: &nether_world,
            streaming: None,
            ticking: None,
        };
        assert!(hub.send_arrival_state(0, Some(now), &mut slab));
        assert_eq!(hub.row(ow).held.stand.get(&(9, 9)), Some(&Readiness::Held));
        assert_eq!(hub.row(nether).key, LevelKey::NETHER);
    }

    fn drain_wire_bytes(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<Vec<u8>> {
        use crate::lan::Out;
        rx.try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            })
            .collect()
    }

    fn tracking_scene(
        guests: usize,
        world_entities: usize,
    ) -> (
        Hub,
        Vec<std::sync::mpsc::Receiver<crate::lan::Out>>,
        crate::lan::TestSlab,
        crate::lan::entity::TrackFixture,
    ) {
        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:entity_type".to_string(),
            sunrise_protocol::registry::Ids::from_names(vec![
                "minecraft:player".to_string(),
                "minecraft:zombie".to_string(),
            ]),
        );
        sync.builtin.registries.insert(
            "minecraft:item".to_string(),
            sunrise_protocol::registry::Ids::from_names(vec!["minecraft:stone".to_string()]),
        );
        let (mut hub, first_rx, mut slab) = hub_with_sync(sync);
        settle_test_body(&mut slab, hub.guests[0].player);
        hub.guests.update(0, |g| {
            g.sent_chunks.insert((0, 0));
        });
        let mut rxs = vec![first_rx];
        for k in 1..guests {
            let (tx, rx) = std::sync::mpsc::channel();
            let pos = [0.5 + (k % 8) as f64 * 0.5, 64.0, 0.5 + (k / 8) as f64 * 0.5];
            let key = slab.alloc_at(pos);
            settle_test_body(&mut slab, key);
            let mut g = Guest::new(
                key,
                crate::lan::Joined {
                    conn: k as u32 + 1,
                    uuid: k as u128 + 1,
                    name: format!("Guest{k}"),
                    properties: Vec::new(),
                    info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                    brand: "sunrise".into(),
                    sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                    latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                k as i32 + 1,
                pos,
                8,
            );
            g.placed = true;
            g.dimension = "minecraft:overworld".into();
            g.sent_chunks.insert((0, 0));
            hub.guests.push(g, &mut slab);
            rxs.push(rx);
        }
        let mut entities = crate::lan::entity::TrackFixture::new();
        for j in 0..world_entities {
            let row = entities.push(
                crate::lan::entity::FixtureRow::new(
                    1000 + j as i32,
                    1000 + j as u128,
                    mod_api::__private::entity_types::ZOMBIE,
                )
                .at([0.5 + (j % 8) as f64, 64.0, 0.5 + ((j / 8) % 8) as f64]),
            );
            row.on_ground = true;
        }
        (hub, rxs, slab, entities)
    }

    fn new_test_store() -> (
        crate::store::level_lifetime::LevelLives,
        crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
    ) {
        let mut lives = crate::store::level_lifetime::LevelLives::default();
        let lifetime = lives.open(sunrise_core::LevelKey::OVERWORLD);
        let store = crate::store::entity_store::EntityStore::new(lifetime);
        (lives, store)
    }

    /// A store-backed test level's world rows: the store's split I/O beside fixture entities.
    struct FixtureWorld<'s, 'f> {
        io: StoreTrackIo<'s>,
        fx: &'f mut crate::lan::entity::TrackFixture,
        ticking: bool,
    }

    impl TrackSource for FixtureWorld<'_, '_> {
        fn admitted_key(&self, k: RowKey) -> Option<crate::store::key::EntityKey> {
            self.fx.admitted_key(k)
        }
        fn identity(&self, k: RowKey) -> TrackIdentity<'_> {
            self.fx.identity(k)
        }
        fn facts(&self, k: RowKey) -> TrackFacts {
            self.fx.facts(k)
        }
        fn before_sync(&mut self, k: RowKey) -> RowDirt {
            self.fx.before_sync(k)
        }
        fn non_default(&self, k: RowKey, out: &mut Vec<super::super::track::DataEntry>) {
            self.fx.non_default(k, out)
        }
        fn pairing_live(&self, k: RowKey, out: &mut PairingInputs) {
            self.fx.pairing_live(k, out)
        }
        fn drain_dirty(&mut self, k: RowKey, dirt: RowDirt) -> DirtyBatch {
            self.fx.drain_dirty(k, dirt)
        }
        fn take_cart_steps(&mut self, k: RowKey, out: &mut Vec<play::MinecartStep>) {
            self.fx.take_cart_steps(k, out)
        }
        fn ack_sync(&mut self, k: RowKey, bits: SyncBits) {
            self.fx.ack_sync(k, bits)
        }
        fn frame_map(&mut self, k: RowKey, out: &mut Vec<crate::lan::entity::FrameMapPacket>) {
            self.fx.frame_map(k, out)
        }
        fn riding(&self) -> &dyn RidingLookup {
            self.fx.riding()
        }
    }

    impl<'s> WorldTrackSource<'s> for FixtureWorld<'s, '_> {
        fn store_io(&mut self) -> &mut StoreTrackIo<'s> {
            &mut self.io
        }
        fn store_read(&self) -> &StoreTrackIo<'s> {
            &self.io
        }
        fn equipment_live(&self, _k: RowKey, out: &mut Vec<(u8, Option<ItemStack>)>) {
            out.clear();
        }
        fn in_entity_ticking_range(&self, _chunk_x: i32, _chunk_z: i32) -> bool {
            self.ticking
        }
    }

    /// Admits every row of `entities` into the store-backed level's tracker, as the game does at its transitions.
    fn admit_scene(
        hub: &mut Hub,
        store: &mut crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
        entities: &mut crate::lan::entity::TrackFixture,
        slab: &mut crate::lan::TestSlab,
    ) {
        let level = overworld(hub);
        let keys = entities.keys();
        let rest = store.level_at_rest().expect("test store at rest");
        let (order, stream, io) = store.split_for_k9_pass(&rest);
        let mut world = FixtureWorld {
            io,
            fx: entities,
            ticking: true,
        };
        let pass = StorePass {
            order,
            stream,
            rest: &rest,
            world: &mut world,
        };
        hub.note_joined_in_store(level, pass, &keys, None, slab);
    }

    fn run_track_pass(
        hub: &mut Hub,
        store: &mut crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
        phase: TrackPhase,
        entities: &mut crate::lan::entity::TrackFixture,
        slab: &mut crate::lan::TestSlab,
    ) {
        run_track_pass_ticking(hub, store, phase, entities, slab, true);
    }

    /// [`run_track_pass`] with every chunk in (`ticking`) or out of the entity-ticking range.
    fn run_track_pass_ticking(
        hub: &mut Hub,
        store: &mut crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
        phase: TrackPhase,
        entities: &mut crate::lan::entity::TrackFixture,
        slab: &mut crate::lan::TestSlab,
        ticking: bool,
    ) {
        let chunks = fixture_chunks(entities);
        run_track_pass_in(hub, store, phase, entities, slab, ticking, &chunks);
    }

    /// An empty loaded column under every fixture row.
    fn fixture_chunks(
        entities: &crate::lan::entity::TrackFixture,
    ) -> sunrise_level::chunk_map::ChunkMap {
        let mut chunks = sunrise_level::chunk_map::ChunkMap::default();
        for row in &entities.rows {
            let [x, _, z] = row.physical.unwrap_or(row.position);
            let key = (
                sunrise_core::mth::floor(x) >> 4,
                sunrise_core::mth::floor(z) >> 4,
            );
            chunks.insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        }
        chunks
    }

    /// [`run_track_pass_ticking`] over a caller-built `chunks`, so a measured pass excludes building them.
    fn run_track_pass_in(
        hub: &mut Hub,
        store: &mut crate::store::entity_store::EntityStore<crate::store::occupant::ServerOccupant>,
        phase: TrackPhase,
        entities: &mut crate::lan::entity::TrackFixture,
        slab: &mut crate::lan::TestSlab,
        ticking: bool,
        chunks: &sunrise_level::chunk_map::ChunkMap,
    ) {
        let level = overworld(hub);
        let rest = store.level_at_rest().expect("test store at rest");
        let (order, stream, io) = store.split_for_k9_pass(&rest);
        let mut world = FixtureWorld {
            io,
            fx: entities,
            ticking,
        };
        let pass = StorePass {
            order,
            stream,
            rest: &rest,
            world: &mut world,
        };
        hub.track_store_level(level, pass, phase, chunks, None, slab);
    }

    #[test]
    fn track_entities_reuses_scratch_buffers_with_identical_packets() {
        let (mut reused, reused_rxs, mut reused_slab, mut reused_entities) = tracking_scene(6, 24);
        let (mut fresh, fresh_rxs, mut fresh_slab, mut fresh_entities) = tracking_scene(6, 24);
        let (_reused_lives, mut reused_store) = new_test_store();
        let (_fresh_lives, mut fresh_store) = new_test_store();
        let level = overworld(&reused);
        let fresh_level = overworld(&fresh);
        admit_scene(
            &mut reused,
            &mut reused_store,
            &mut reused_entities,
            &mut reused_slab,
        );
        admit_scene(
            &mut fresh,
            &mut fresh_store,
            &mut fresh_entities,
            &mut fresh_slab,
        );
        for tick in 0..6usize {
            for (hub, slab, entities) in [
                (&mut reused, &mut reused_slab, &mut reused_entities),
                (&mut fresh, &mut fresh_slab, &mut fresh_entities),
            ] {
                for i in 0..hub.guests.len() {
                    let x = 0.5 + (i % 8) as f64 * 0.5 + tick as f64 * 0.25;
                    let z = 0.5 + (i / 8) as f64 * 0.5;
                    move_to_xz(hub, slab, i, [x, z]);
                    parts_of(hub, slab, i).presence.sneaking = (tick + i).is_multiple_of(2);
                }
                for (j, e) in entities.rows.iter_mut().enumerate() {
                    e.position[0] += 0.125;
                    e.yaw = ((tick * 15 + j) % 360) as f32;
                }
            }
            fresh.track_guests = Vec::new();
            fresh.track_viewer_conns = Vec::new();
            fresh.track_present = Default::default();
            fresh.track_gone = Vec::new();
            fresh.levels[fresh_level].entities.reset_scratch_for_test();

            run_track_pass(
                &mut reused,
                &mut reused_store,
                TrackPhase::Scheduled,
                &mut reused_entities,
                &mut reused_slab,
            );
            run_track_pass(
                &mut fresh,
                &mut fresh_store,
                TrackPhase::Scheduled,
                &mut fresh_entities,
                &mut fresh_slab,
            );

            for (i, (rx_a, rx_b)) in reused_rxs.iter().zip(&fresh_rxs).enumerate() {
                assert_eq!(
                    drain_wire_bytes(rx_a),
                    drain_wire_bytes(rx_b),
                    "tick {tick}, guest {i}"
                );
            }
        }
        assert_eq!(reused_store.tracker().len(), 6 + 24);
        assert_eq!(fresh_store.tracker().len(), 6 + 24);
        assert_eq!(reused.track_guests.len(), 6);
        assert!(reused.levels[level].entities.active_capacity() >= 6);
    }

    #[cfg(not(feature = "tracker-send-bench"))]
    #[test]
    fn track_entities_steady_state_allocations_do_not_grow_with_guest_count() {
        let measure_steady = |guests: usize, world_entities: usize, equipped: bool| {
            let (mut hub, rxs, mut slab, mut entities) = tracking_scene(guests, world_entities);
            if equipped {
                for i in 0..hub.guests.len() {
                    let key = hub.guests[i].player;
                    let rec = slab.record_mut(key).unwrap();
                    rec.inventory[0] = Some(ItemStack::new("minecraft:stone", 1));
                    rec.armor[0] = Some(ItemStack::new("minecraft:unmapped_hat", 1));
                }
            }
            let (_lives, mut store) = new_test_store();
            admit_scene(&mut hub, &mut store, &mut entities, &mut slab);
            for _ in 0..2 {
                run_track_pass(
                    &mut hub,
                    &mut store,
                    TrackPhase::Scheduled,
                    &mut entities,
                    &mut slab,
                );
                for rx in &rxs {
                    let _ = drain_wire_bytes(rx);
                }
            }
            let level = overworld(&hub);
            let placed_cap = hub.track_guests.capacity();
            let active_cap = hub.levels[level].entities.active_capacity();
            let chunks = fixture_chunks(&entities);
            let (_, counts) = sunrise_threads::allocation_probe::measure(|| {
                run_track_pass_in(
                    &mut hub,
                    &mut store,
                    TrackPhase::Scheduled,
                    &mut entities,
                    &mut slab,
                    true,
                    &chunks,
                );
            });
            assert_eq!(store.tracker().len(), guests + world_entities);
            assert!(hub.track_guests.capacity() >= placed_cap && placed_cap >= guests);
            assert!(hub.levels[level].entities.active_capacity() >= active_cap);
            counts
        };

        let small = measure_steady(4, 200, false);
        let medium = measure_steady(16, 200, false);
        let large = measure_steady(20, 200, false);
        let equipped_small = measure_steady(4, 200, true);
        let equipped_medium = measure_steady(16, 200, true);
        assert_eq!(
            medium.calls, small.calls,
            "steady allocation count grew between 4 and 16 guests: small={small:?} medium={medium:?}"
        );
        assert_eq!(
            equipped_small.calls, small.calls,
            "equipped guests allocated in steady state: empty={small:?} equipped={equipped_small:?}"
        );
        assert_eq!(
            equipped_medium.calls, equipped_small.calls,
            "equipped steady allocation count grew between 4 and 16 guests: small={equipped_small:?} medium={equipped_medium:?}"
        );
        assert!(
            small.calls <= 6,
            "expected constant O(1) steady allocation calls for 4 guests + 200 entities: {small:?}"
        );
        assert!(
            large.bytes < (20 + 200) * 48,
            "steady allocation bytes too large for 20 guests + 200 entities: {large:?}"
        );
    }

    #[test]
    fn unnegotiated_and_disabled_attachment_sync_skips_player_attachments_map() {
        crate::lan::entity::with_synced_tags(&["test:badge"], || {
            use sunrise_core::nbt::Tag;
            use sunrise_mod_runtime::attachments::AttachmentSync;
            use sunrise_protocol::payload_negotiation::{Control, Negotiation};

            let negotiated_sender = || {
                let local =
                    crate::raw_payloads::Local::capture(crate::raw_payloads::Side::Server).unwrap();
                let mut neg = Negotiation::new(local.manifest.clone());
                neg.receive(Control::Offer(local.manifest.clone())).unwrap();
                let accepted = neg.accepted().unwrap().to_vec();
                let transport = crate::raw_payloads::Transport::new(
                    local,
                    crate::raw_payloads::Side::Server,
                    crate::lan::PAYLOAD_RECORD_OVERHEAD,
                );
                transport.accept(&accepted).unwrap();
                transport.finish_configuration().unwrap();
                crate::lan::PlayerSender::payload_executor_test_sender(transport)
            };

            let make_hub = |with_badge: bool, negotiate_viewer: bool, sync_attachments: bool| {
                let mut sync = SyncData::empty();
                sync.builtin.registries.insert(
                    "minecraft:entity_type".to_string(),
                    sunrise_protocol::registry::Ids::from_names(vec![
                        "minecraft:player".to_string(),
                    ]),
                );
                let (mut hub, _bob_rx, mut slab) = hub_with_sync(sync);
                hub.sync_attachments = sync_attachments;
                let bob = hub.guests.update(0, |g| {
                    g.sent_chunks.insert((0, 0));
                    g.player
                });
                settle_test_body(&mut slab, bob);
                if with_badge {
                    slab.record_mut(bob)
                        .unwrap()
                        .attachments
                        .apply_sync(AttachmentSync {
                            namespace: "test".into(),
                            name: "badge".into(),
                            value: Some([("n".into(), Tag::Int(9))].into()),
                        });
                }
                let (ann_sender, ann_queued): (_, Box<dyn Fn() -> Vec<Vec<u8>>>) =
                    if negotiate_viewer {
                        let (sender, queued) = negotiated_sender();
                        (sender, Box::new(queued))
                    } else {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let sender = crate::lan::PlayerSender::new(tx, std::sync::Arc::default());
                        (sender, Box::new(move || drain_wire_bytes(&rx)))
                    };
                let mut ann = Guest::new(
                    slab.alloc_at([2.5, 64.0, 0.5]),
                    crate::lan::Joined {
                        conn: 2,
                        uuid: 2,
                        name: "Ann".into(),
                        properties: Vec::new(),
                        info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                        brand: "sunrise".into(),
                        sender: ann_sender,
                        latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                        address: "127.0.0.1:25566".parse().unwrap(),
                        expected: false,
                    },
                    2,
                    [2.5, 64.0, 0.5],
                    8,
                );
                ann.placed = true;
                ann.dimension = "minecraft:overworld".into();
                ann.sent_chunks.insert((0, 0));
                hub.guests.push(ann, &mut slab);
                (hub, slab, ann_queued)
            };

            // Disabled sync_attachments skips player_attachments even for a negotiated viewer.
            {
                let (mut hub, slab, _) = make_hub(true, true, false);
                let mut outs = vec![Vec::new(); 2];
                let (viewers, player_attachments) = hub.guests.tracking_viewers_and_views(
                    |g| g.watches_level("minecraft:overworld"),
                    outs.iter_mut(),
                    false,
                    false,
                    ("minecraft:overworld", &mut []),
                    &slab,
                );
                assert_eq!(viewers.len(), 2);
                assert!(viewers.iter().all(|v| v.attachment_sender.is_none()));
                assert!(player_attachments.is_empty());
                assert_eq!(player_attachments.capacity(), 0);
            }

            // Enabled sync_attachments with no negotiated viewer also skips player_attachments.
            {
                let (mut hub, slab, _) = make_hub(true, false, true);
                let mut outs = vec![Vec::new(); 2];
                let (viewers, player_attachments) = hub.guests.tracking_viewers_and_views(
                    |g| g.watches_level("minecraft:overworld"),
                    outs.iter_mut(),
                    false,
                    true,
                    ("minecraft:overworld", &mut []),
                    &slab,
                );
                assert_eq!(viewers.len(), 2);
                assert!(viewers.iter().all(|v| v.attachment_sender.is_none()));
                assert!(player_attachments.is_empty());
                assert_eq!(player_attachments.capacity(), 0);
            }

            // Enabled sync_attachments with a negotiated viewer populates player_attachments.
            {
                let (mut hub, slab, _) = make_hub(true, true, true);
                let mut outs = vec![Vec::new(); 2];
                let (viewers, player_attachments) = hub.guests.tracking_viewers_and_views(
                    |g| g.watches_level("minecraft:overworld"),
                    outs.iter_mut(),
                    false,
                    true,
                    ("minecraft:overworld", &mut []),
                    &slab,
                );
                assert_eq!(viewers.len(), 2);
                assert!(viewers[1].attachment_sender.is_some());
                assert_eq!(player_attachments.len(), 1);
            }

            // Wire packets with sync_attachments=false match a session with no attachments.
            let (mut disabled_hub, mut disabled_slab, disabled_queued) =
                make_hub(true, true, false);
            let (mut plain_hub, mut plain_slab, plain_queued) = make_hub(false, true, false);
            let (_lives_a, mut store_a) = new_test_store();
            let (_lives_b, mut store_b) = new_test_store();
            let mut no_entities = crate::lan::entity::TrackFixture::new();
            run_track_pass(
                &mut disabled_hub,
                &mut store_a,
                TrackPhase::Scheduled,
                &mut no_entities,
                &mut disabled_slab,
            );
            run_track_pass(
                &mut plain_hub,
                &mut store_b,
                TrackPhase::Scheduled,
                &mut no_entities,
                &mut plain_slab,
            );
            assert_eq!(disabled_queued(), plain_queued());

            #[cfg(not(feature = "tracker-send-bench"))]
            {
                let (mut with_att, slab_a, _) = make_hub(true, true, false);
                let (mut without_att, slab_b, _) = make_hub(false, true, false);
                let mut outs_a = vec![Vec::new(); 2];
                let mut outs_b = vec![Vec::new(); 2];
                let (_, counts_with) = sunrise_threads::allocation_probe::measure(|| {
                    with_att.guests.tracking_viewers_and_views(
                        |g| g.watches_level("minecraft:overworld"),
                        outs_a.iter_mut(),
                        false,
                        false,
                        ("minecraft:overworld", &mut []),
                        &slab_a,
                    )
                });
                let (_, counts_without) = sunrise_threads::allocation_probe::measure(|| {
                    without_att.guests.tracking_viewers_and_views(
                        |g| g.watches_level("minecraft:overworld"),
                        outs_b.iter_mut(),
                        false,
                        false,
                        ("minecraft:overworld", &mut []),
                        &slab_b,
                    )
                });
                assert_eq!(
                    (counts_with.calls, counts_with.bytes),
                    (counts_without.calls, counts_without.bytes)
                );
            }
        });
    }

    #[test]
    fn registry_id_minecraft_and_default_mob_variants_refresh_on_sync_swap() {
        use sunrise_protocol::packets::configuration::{RegistryData, RegistryEntry};
        let make_sync = |entries: &[(&str, &[&str])]| {
            let mut sync = SyncData::empty();
            for &(registry, names) in entries {
                sync.dynamic.add(RegistryData {
                    registry: registry.to_owned(),
                    entries: names
                        .iter()
                        .map(|id| RegistryEntry {
                            id: (*id).to_owned(),
                            data: None,
                        })
                        .collect(),
                });
            }
            sync
        };
        let long_path = "a".repeat(96);
        let long_full = format!("minecraft:{long_path}");
        let initial = make_sync(&[
            (
                "minecraft:frog_variant",
                &["test:cold", "minecraft:temperate"],
            ),
            ("minecraft:pig_variant", &["minecraft:temperate"]),
            ("minecraft:test_long", &[long_full.as_str()]),
        ]);
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "VariantCacheTest".into(), 2)
        };
        let sync_arc = Arc::new(initial);
        let lan = crate::lan::Lan::start_with(sync_arc.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        let mut hub = Hub::new(
            lan,
            sync_arc,
            encoder,
            HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 10,
                simulation_distance: 10,
                allow_flight: false,
                seed: 0,
                max_players: 20,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
            crate::test_resources::loop_context(
                sunrise_world::native_load_context::LoopSide::Server,
            ),
        );
        assert_eq!(
            hub.registry_id_minecraft("minecraft:frog_variant", "temperate"),
            hub.registry_id("minecraft:frog_variant", "minecraft:temperate")
        );
        assert_eq!(
            hub.registry_id_minecraft("minecraft:test_long", &long_path),
            Some(0)
        );
        #[cfg(not(feature = "tracker-send-bench"))]
        {
            let (id, counts) = sunrise_threads::allocation_probe::measure(|| {
                hub.registry_id_minecraft("minecraft:frog_variant", "temperate")
            });
            assert_eq!(id, Some(1));
            assert_eq!(counts.calls, 0);
        }
        let first = hub.default_mob_variants();
        assert_eq!(first.frog, Some(1));
        assert_eq!(first.pig, Some(0));
        assert_eq!(first.cow, None);
        // Direct write to pub `hub.sync` invalidates cached variants without reload_resources.
        let replacement = make_sync(&[
            ("minecraft:frog_variant", &["minecraft:temperate"]),
            (
                "minecraft:cow_variant",
                &["test:a", "test:b", "minecraft:temperate"],
            ),
        ]);
        hub.sync = Arc::new(replacement);
        let swapped = hub.default_mob_variants();
        assert_eq!(swapped.frog, Some(0));
        assert_eq!(swapped.pig, None);
        assert_eq!(swapped.cow, Some(2));
    }

    #[test]
    fn player_body_sync_bits_and_store_backed_isolation() {
        use crate::store::entity_store::SyncBits;
        use sunrise_core::geometry::Vec3;

        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:entity_type".to_string(),
            sunrise_protocol::registry::Ids::from_names(vec!["minecraft:player".to_string()]),
        );
        let (mut hub, bob_rx, mut slab) = hub_with_sync(sync);
        let bob = hub.guests[0].player;
        settle_test_body(&mut slab, bob);
        hub.guests.update(0, |g| g.sent_chunks.insert((0, 0)));
        let (tx, ann_rx) = std::sync::mpsc::channel();
        let ann_key = slab.alloc_at([2.5, 64.0, 0.5]);
        settle_test_body(&mut slab, ann_key);
        let mut ann = Guest::new(
            ann_key,
            crate::lan::Joined {
                conn: 2,
                uuid: 2,
                name: "Ann".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
                latency: std::sync::Arc::default(),
                address: "127.0.0.1:25566".parse().unwrap(),
                expected: false,
            },
            2,
            [2.5, 64.0, 0.5],
            8,
        );
        ann.placed = true;
        ann.dimension = "minecraft:overworld".into();
        ann.sent_chunks.insert((0, 0));
        hub.guests.push(ann, &mut slab);

        let level = overworld(&hub);
        let (_lives, mut store) = new_test_store();
        let mut no_entities = crate::lan::entity::TrackFixture::new();
        run_track_pass(
            &mut hub,
            &mut store,
            TrackPhase::Scheduled,
            &mut no_entities,
            &mut slab,
        );
        let _ = drain_wire_bytes(&bob_rx);
        let _ = drain_wire_bytes(&ann_rx);

        {
            let mut parts = parts_of(&hub, &mut slab, 0);
            let motion = parts.body.motion_mut().unwrap();
            motion.velocity = Vec3::new(0.25, 0.5, 0.0);
            motion.request_sync(SyncBits::VELOCITY);
        }
        // Store-backed level must ignore track_level_entities and leave sync bits untouched.
        hub.track_level_entities(
            level,
            TrackPhase::Scheduled,
            &[],
            &mut no_entities,
            None,
            &mut slab,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::VELOCITY
        );
        // A paused or view-only pass never manufactures a send: the request stays unspent.
        run_track_pass(
            &mut hub,
            &mut store,
            TrackPhase::VisibilityOnly,
            &mut no_entities,
            &mut slab,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::VELOCITY
        );

        run_track_pass(
            &mut hub,
            &mut store,
            TrackPhase::Scheduled,
            &mut no_entities,
            &mut slab,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::EMPTY
        );
        let self_motions: Vec<_> = queued_play_packets(&bob_rx)
            .filter(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
            .collect();
        let tracker_motions: Vec<_> = queued_play_packets(&ann_rx)
            .filter(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
            .collect();
        assert_eq!(self_motions.len(), 1);
        assert_eq!(tracker_motions.len(), 1);

        {
            let mut parts = parts_of(&hub, &mut slab, 0);
            let motion = parts.body.motion_mut().unwrap();
            motion.velocity = Vec3::new(0.0, 0.75, 0.0);
            motion.request_sync(SyncBits::NEEDS);
        }
        run_track_pass(
            &mut hub,
            &mut store,
            TrackPhase::Scheduled,
            &mut no_entities,
            &mut slab,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::EMPTY
        );
        assert!(
            !queued_play_packets(&bob_rx).any(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
        );
        assert!(
            queued_play_packets(&ann_rx).any(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
        );

        // Outside the entity-ticking range a stationary player row skips sendChanges and keeps its request.
        {
            let mut parts = parts_of(&hub, &mut slab, 0);
            let motion = parts.body.motion_mut().unwrap();
            motion.velocity = Vec3::new(0.5, 0.0, 0.0);
            motion.request_sync(SyncBits::VELOCITY);
        }
        run_track_pass_ticking(
            &mut hub,
            &mut store,
            TrackPhase::Scheduled,
            &mut no_entities,
            &mut slab,
            false,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::VELOCITY
        );
        assert!(
            !queued_play_packets(&ann_rx).any(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
        );
        run_track_pass(
            &mut hub,
            &mut store,
            TrackPhase::Scheduled,
            &mut no_entities,
            &mut slab,
        );
        assert_eq!(
            view_of(&hub, &slab, 0).body.motion().unwrap().sync_bits(),
            SyncBits::EMPTY
        );
        assert!(
            queued_play_packets(&ann_rx).any(|p| matches!(p, C::SetEntityMotion(m) if m.id == 1))
        );
    }
}
