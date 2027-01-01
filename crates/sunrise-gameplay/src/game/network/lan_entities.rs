//! The entities beyond mobs and items that a server tracks to its clients, who rides what, and the live K9 world adapter.
use crate::game::ServerGame;
use crate::game::server_side::maps_server::{FrameMaps, framed_map_id};
use crate::game::server_side::players::ServerPlayersRef;
use std::{cell::RefCell, sync::Arc};
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_gameplay_common::game::{
    minecarts::MinecartRailGameExt as _, resident_state::LevelBodies,
};
use sunrise_protocol::{
    buf::pack_degrees,
    packets::play::{self, MinecartStep},
};
use sunrise_sim::{
    items::ItemStack,
    lan::{
        PlayerBodies as _, PlayerKey,
        entity::{
            DirtyBatch, FrameMapPacket, Riding, RidingLookup, RidingWire, RowDirt, RowKey,
            RowSyncHint, TrackFacts, TrackIdentity, TrackProbe, TrackSource,
            entity_section_accessible,
        },
        hub::WorldTrackSource,
        player_record::PlayerBody,
        track::{ConnIncarnation, DataEntry, PairingInputs, TrackKey, TrackTag},
    },
    mobs::{
        Mob, MobSyncedRef, Species, Who,
        finalize::{self, EquipmentRead},
        leash::Holder,
    },
    store::{
        base::{BaseFlags, EntityBase, SHARED_FLAG_FALL_FLYING},
        classes_generated::kind_spec,
        entity_store::{StoreTrackIo, SyncBits},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
    },
    ticket_levels::Levels,
};
use sunrise_world::attributes::entity::Catalog;

#[inline(always)]
pub(in crate::game::server_side) fn candidate_entity_id(next: u32) -> u32 {
    next + 1
}

#[inline(always)]
pub(in crate::game::server_side) fn advance_entity_id_counter(next: &mut u32) {
    *next += 1;
}

#[inline(always)]
pub(in crate::game::server_side) fn commit_next_entity_id(next: &mut u32) -> u32 {
    advance_entity_id_counter(next);
    *next
}

#[inline(always)]
pub(in crate::game::server_side) fn commit_decoded_entity_id(next: &mut u32, decoded_id: u32) {
    *next = decoded_id;
}

impl ServerGame<'_> {
    /// `Entity.nextEntityId`: the id a new entity takes from the one counter.
    pub fn take_entity_id(&mut self) -> u32 {
        commit_next_entity_id(&mut self.server.next_entity)
    }

    /// Whether the id counter is within [`ENTITY_ID_HEADROOM`] of the end, named once in the log.
    pub(in crate::game) fn entity_ids_exhausted(&mut self) -> bool {
        let exhausted = self.server.next_entity >= u32::MAX - ENTITY_ID_HEADROOM;
        if exhausted && !self.common.native_lifecycle.ids_exhausted_told {
            self.common.native_lifecycle.ids_exhausted_told = true;
            log::error!(
                "entity ids exhausted: {} of {} handed out; no entity spawns until the world reopens",
                self.server.next_entity,
                u32::MAX
            );
        }
        exhausted
    }
}

/// The ids kept back below `u32::MAX`: more than one tick hands out (a dragon takes nine).
pub(in crate::game) const ENTITY_ID_HEADROOM: u32 = 1 << 24;

impl ServerGame<'_> {
    /// The entities players started and stopped tracking, told to the mods in each player's order.
    pub(in crate::game::server_side) fn run_native_tracking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let batches = match self.server.lan.as_mut() {
            Some(host) => std::mem::take(&mut host.hub.native_tracking),
            None => return,
        };
        let tell = self.common.is_logical_server();
        for mut batch in batches {
            // Packet order; the stops a respawn or a level change made without one come first.
            batch.events.sort_by_key(|e| e.at.unwrap_or(0));
            let mut held = std::mem::take(&mut batch.held).into_iter();
            let mut sent = 0;
            // Removals a captured sound still needs go out after it, from `lan_broadcast_effects`.
            let mut waiting = Vec::new();
            let mut after_sounds = Vec::new();
            for mut e in std::mem::take(&mut batch.events) {
                if let Some(at) = e.at.filter(|&at| at > sent) {
                    let part = held.by_ref().take(at - sent).collect();
                    waiting.extend(self.send_tracking_out(batch.conn, part));
                    sent = at;
                }
                if !e.start && waiting.contains(&e.entity) {
                    e.at = None;
                    after_sounds.push(e);
                } else if tell {
                    self.tell_tracking(lp, batch.player, &batch.name, &e);
                }
            }
            let _ = self.send_tracking_out(batch.conn, held.collect());
            if !after_sounds.is_empty()
                && let Some(host) = self.server.lan.as_mut()
            {
                host.hub
                    .tracking_after_sounds
                    .push(sunrise_sim::lan::hub::TrackingBatch {
                        events: after_sounds,
                        held: Vec::new(),
                        ..batch
                    });
            }
        }
    }

    /// The stops whose removal waited for a captured sound, told once it has been sent.
    pub(in crate::game::server_side) fn run_tracking_after_sounds(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if host.hub.tracking_after_sounds.is_empty() {
            return;
        }
        let later = std::mem::take(&mut host.hub.tracking_after_sounds);
        host.hub.native_tracking.extend(later);
        self.run_native_tracking(lp);
    }

    fn send_tracking_out(&self, conn: u32, part: Vec<sunrise_sim::lan::Body>) -> Vec<i32> {
        match self.server.lan.as_ref() {
            Some(host) => host.hub.send_tracking_out(conn, part),
            None => Vec::new(),
        }
    }

    /// One start or stop of tracking, told to the mods.
    pub(in crate::game::server_side) fn tell_tracking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        name: &str,
        e: &sunrise_sim::lan::entity::TrackEvent,
    ) {
        let (id, kind) = (e.entity as u32, &*e.tracked.kind);
        if e.start {
            self.native_player_start_tracking(lp, player, name, id, e.tracked.uuid, kind);
        } else {
            self.native_player_stop_tracking(lp, player, name, id, e.tracked.uuid, kind);
        }
    }

    /// The host's own body in this level with its entity id, a rider or a carrier like any guest's.
    pub(in crate::game::server_side) fn console_rider_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<(PlayerBody, i32)> {
        let store = &lp.common.lv.store;
        let id = self
            .server
            .players
            .header(PlayerKey::CONSOLE)
            .map(|header| header.identity.entity_id)
            .filter(|&id| id != 0)?;
        let body = self
            .server
            .levels
            .0
            .player_homes()
            .home(PlayerKey::CONSOLE)
            .filter(|home| home.level == store.instance())
            .map(|home| home.body)
            .or_else(|| {
                (self.server.players.actor().is_none())
                    .then(|| lp.common.pl.player.current_guard())
                    .flatten()
                    .map(|guard| PlayerBody {
                        key: PlayerKey::CONSOLE,
                        guard,
                    })
            })?;
        store.player_body(body).is_some().then_some((body, id))
    }

    /// Who rides what (`Entity.getPassengers`) in the store's seat order, for callers that keep a [`Riding`].
    pub fn lan_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        _guests: &[(u32, i32)],
        riding: &mut Riding,
    ) {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let mut riders: Vec<(PlayerBody, i32)> = Vec::new();
        for key in self
            .server
            .players
            .iter()
            .map(|(key, _)| key)
            .chain(self.server.players.actor())
        {
            if key == PlayerKey::CONSOLE {
                continue;
            }
            let Some(body) = players.current_player_body(key) else {
                continue;
            };
            let Some(id) = self
                .server
                .players
                .header(key)
                .map(|header| header.identity.entity_id)
            else {
                continue;
            };
            riders.push((body, id));
        }
        riders.extend(self.console_rider_body(lp));
        RidingWire::new(&lp.common.lv.store, &riders).populate_riding(riding);
        self.tell_vehicle_players(riding);
    }

    /// The vehicle players' own `SetPassengers` read straight from the store's seats, nothing built when no player carries anything.
    pub(in crate::game::server_side) fn tell_vehicle_players_wire(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let console = self.console_rider_body(lp);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        host.hub.console_rider = console;
        let store = &lp.common.lv.store;
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let graph = store.riding();
        let nothing_carried = host.hub.riding.told_self.is_empty()
            && host.hub.guests.iter().all(|g| {
                players
                    .current_player_body(g.player)
                    .is_none_or(|body| !graph.has_passengers(ServerOccupant::Player(body)))
            });
        if nothing_carried {
            return;
        }
        let mut riders = Vec::new();
        host.hub.fill_rider_wires(&players, &mut riders);
        let wire = RidingWire::new(store, &riders);
        let guests = &host.hub.guests;
        let told_self = &mut host.hub.riding.told_self;
        for g in guests {
            let now = wire.passengers_of_wire(g.entity_id);
            let told = told_self.get(&g.entity_id).map_or(&[][..], Vec::as_slice);
            if now.as_slice() == told {
                continue;
            }
            g.send(&play::Clientbound::SetPassengers(play::SetPassengers {
                vehicle: g.entity_id,
                passengers: now.to_vec(),
            }));
            if now.is_empty() {
                told_self.remove(&g.entity_id);
            } else {
                told_self.insert(g.entity_id, now.to_vec());
            }
        }
        told_self.retain(|id, _| guests.iter().any(|g| g.entity_id == *id));
    }
}

/// One guest as the live adapter resolves leash holders and projectile owners, copied before the send.
#[derive(Clone, Copy)]
struct GuestWire {
    conn: u32,
    incarnation: ConnIncarnation,
    uuid: u128,
    entity_id: i32,
    here: bool,
}

/// The level inputs a K9 pass reads beside the store and the bodies, computed before the send so it borrows neither the game nor the hub.
pub(in crate::game::server_side) struct LiveInputs {
    ticking: Levels,
    guests: Vec<GuestWire>,
    riders: Vec<(PlayerBody, i32)>,
    attributes: Arc<Catalog>,
    player_uuid: Option<[i32; 4]>,
    improved_carts: bool,
    speeds: RefCell<super::lan_attributes::SpeedByType>,
}

/// The guest and rider buffers an add point's [`LiveInputs`] borrow, kept warm on the host between add points.
#[derive(Default)]
pub(in crate::game::server_side) struct LiveScratch {
    guests: Vec<GuestWire>,
    riders: Vec<(PlayerBody, i32)>,
}

#[cfg(test)]
impl LiveScratch {
    /// The guest and rider buffers' capacities.
    pub(in crate::game::server_side) fn capacities(&self) -> (usize, usize) {
        (self.guests.capacity(), self.riders.capacity())
    }
}

/// `ServerEntity`'s live view of a store-backed level's entity rows: facts are read on demand from the store and the family bodies, never snapshotted.
pub struct LiveWorld<'s> {
    io: StoreTrackIo<'s>,
    bodies: &'s mut LevelBodies,
    inputs: LiveInputs,
    /// The game's maps a scheduled pass's item frames tick; None for passes that send no changes.
    frame_maps: Option<FrameMaps<'s>>,
    /// Admission inside a journal scope, whose `updateDataBeforeSync` ran journaled before the split.
    scoped: bool,
}

/// How an add point orders its keys: `getSelfAndPassengers` per tree, or exactly as given.
#[derive(Clone, Copy)]
enum JoinOrder {
    Trees,
    Given,
}

/// The tracker family of `key`: a mod's general row first, then the kind's own family, then a mod mob or thrown projectile's body.
fn track_family(bodies: &LevelBodies, key: EntityKey, base: &EntityBase) -> Family {
    if bodies.general.contains(key) {
        return Family::General;
    }
    if let Some(spec) = kind_spec(base.kind) {
        return spec.family;
    }
    if bodies.mobs.contains(key) {
        Family::Mob
    } else if bodies.projectiles.contains(key) {
        Family::Projectile
    } else {
        Family::Other
    }
}

/// The block `getAddEntityPacket` names for a frame, painting or knot (`ClientboundAddEntityPacket(entity, data, getPos())`); None for the rest.
fn add_anchor(bodies: &LevelBodies, family: Family, key: EntityKey) -> Option<[f64; 3]> {
    let anchor = match family {
        Family::ItemFrame => bodies.item_frames.get(key).map(|f| f.pos),
        Family::Painting => bodies.paintings.get(key).map(|p| p.pos),
        Family::Knot => bodies.knots.get(key).map(|k| k.fence),
        _ => None,
    };
    anchor.map(|pos| pos.map(f64::from))
}

/// One store entity as `addEntity` (see `lan/mod.rs`) meets it: admitted, parked until its section is accessible, or not the tracker's.
enum Arrival {
    Admit(RowKey),
    Park,
    Drop,
}

/// Whether live entity `key` with wire id `id` is a tracked family in an accessible section (`PersistentEntitySectionManager`), by its physical position.
fn arrival(lp: &crate::game::server_side::ServerTurn, key: EntityKey, id: u32) -> Arrival {
    let lv = &lp.common.lv;
    let live = |base: &&EntityBase| !base.is_removed() && base.id.get() == id;
    let Some(base) = lv.store.base(key).filter(live) else {
        return Arrival::Drop;
    };
    if !tracks_family(&lv.bodies, track_family(&lv.bodies, key, base), key) {
        return Arrival::Drop;
    }
    if entity_section_accessible(&lv.world.chunks, base.position().components()) {
        Arrival::Admit(TrackKey::Entity(TrackTag { id }))
    } else {
        Arrival::Park
    }
}

/// Whether the K9 tracker carries `key`'s family: hooks are tracked by their own path, and a mob, item or orb needs its body.
fn tracks_family(bodies: &LevelBodies, family: Family, key: EntityKey) -> bool {
    match family {
        Family::Hook => false,
        Family::Mob => bodies.mobs.contains(key),
        Family::Item => bodies.items.contains(key),
        Family::Orb => bodies.orbs.contains(key),
        _ => true,
    }
}

/// The knot on `fence`'s wire id, the holder a lead tied there names.
fn knot_wire_id(bodies: &LevelBodies, io: &StoreTrackIo<'_>, fence: [i32; 3]) -> Option<i32> {
    let (knot, _) = bodies.knots.iter().find(|(_, knot)| knot.fence == fence)?;
    Some(io.base(knot)?.id.get() as i32)
}

impl<'s> LiveWorld<'s> {
    pub(in crate::game::server_side) fn new(
        io: StoreTrackIo<'s>,
        bodies: &'s mut LevelBodies,
        inputs: LiveInputs,
    ) -> Self {
        Self {
            io,
            bodies,
            inputs,
            frame_maps: None,
            scoped: false,
        }
    }

    /// This adapter for an add point's admission; `scoped` (inside a journal scope) makes `before_sync` a no-op.
    pub(in crate::game::server_side) fn scoped(mut self, scoped: bool) -> Self {
        self.scoped = scoped;
        self
    }

    /// This adapter for a scheduled pass, whose `sendChanges` ticks the item frames' maps over `frame_maps`.
    pub(in crate::game::server_side) fn with_frame_maps(
        mut self,
        frame_maps: FrameMaps<'s>,
    ) -> Self {
        self.frame_maps = Some(frame_maps);
        self
    }

    /// The pass's movement-speed scratch, handed back to the host for the next pass.
    pub(in crate::game::server_side) fn finish(self) -> super::lan_attributes::SpeedByType {
        self.inputs.speeds.into_inner()
    }

    /// An add point's speed scratch and guest and rider buffers, handed back to the host for the next one.
    fn finish_join(self) -> (super::lan_attributes::SpeedByType, LiveScratch) {
        let LiveInputs {
            guests,
            riders,
            speeds,
            ..
        } = self.inputs;
        (speeds.into_inner(), LiveScratch { guests, riders })
    }

    fn resolve(&self, k: RowKey) -> Option<EntityKey> {
        let TrackKey::Entity(TrackTag { id }) = k else {
            return None;
        };
        match self.io.by_id(mod_api::EntityId::new(id)?)? {
            ServerOccupant::Entity(key) => Some(key),
            ServerOccupant::Player(_) => None,
        }
    }

    /// The live entity behind an admitted row; the pass retires stale rows before it reads one, so a miss is a lifecycle violation.
    fn live(&self, k: RowKey) -> (EntityKey, &EntityBase) {
        let base = self
            .resolve(k)
            .and_then(|key| Some((key, self.io.base(key)?)));
        base.unwrap_or_else(|| panic!("K9 row {} has no live store entity", k.id()))
    }

    fn mob_synced(&self, key: EntityKey) -> Option<MobSyncedRef<'_>> {
        MobSyncedRef::stored(self.io.base(key)?, self.io.cold(key)?, self.io.body(key)?)
    }

    #[cfg(debug_assertions)]
    fn attributes_dirty(&self, key: EntityKey) -> bool {
        let bodies = &*self.bodies;
        match bodies.mobs.get(key) {
            Some(m) => m.extra.live.built(),
            None => bodies.armor_stands.get(key).and_then(|a| a.live.built()),
        }
        .is_some_and(|l| !l.sync().is_empty())
    }

    fn guest_entity(&self, found: impl Fn(&GuestWire) -> bool) -> Option<i32> {
        self.inputs
            .guests
            .iter()
            .find(|g| found(g))
            .map(|g| g.entity_id)
    }

    /// `Leashable.getLeashHolder`'s wire id for a mob: a player by saved uuid or by the connection that tied it.
    fn mob_leash(&self, key: EntityKey, m: &Mob) -> Option<i32> {
        match m.extra.leash? {
            Holder::Player => match m.extra.leash_player {
                Some(u) => {
                    self.guest_entity(|g| sunrise_sim::lan::playerdata::uuid_ints(g.uuid) == u)
                }
                None => {
                    let selected = self.bodies.living.get(key).and_then(|cold| cold.selected)?;
                    self.guest_entity(|g| g.incarnation == selected)
                }
            },
            Holder::Mob(id) | Holder::Boat(id) => Some(id as i32),
            Holder::Knot(p) => knot_wire_id(&*self.bodies, &self.io, p),
        }
    }

    /// A boat's lead holder: a player here by the boat's saved uuid or the world's own player.
    fn boat_leash(&self, b: &sunrise_gameplay_common::game::boats_common::Boat) -> Option<i32> {
        match b.leash? {
            Holder::Player => {
                let uuid = b.leash_player.or(self.inputs.player_uuid)?;
                self.guest_entity(|g| {
                    g.here && sunrise_sim::lan::playerdata::uuid_ints(g.uuid) == uuid
                })
            }
            Holder::Mob(id) | Holder::Boat(id) => Some(id as i32),
            Holder::Knot(p) => knot_wire_id(&*self.bodies, &self.io, p),
        }
    }

    /// `ClientboundAddEntityPacket`'s owner data: the throwing guest's id, a mob owner's id, else 0.
    fn owner_data(&self, guest: Option<u32>, who: Option<Who>) -> i32 {
        if let Some(id) = guest.and_then(|conn| self.guest_entity(|g| g.conn == conn)) {
            return id;
        }
        match who {
            Some(Who::Mob(id)) => id as i32,
            Some(Who::Player) | None => 0,
        }
    }

    fn facts_of(&self, key: EntityKey, base: &EntityBase) -> TrackFacts {
        let family = track_family(&*self.bodies, key, base);
        let at = base.position();
        // `Painting.trackingPosition` is its block's lower corner; every other entity tracks where it is.
        let tracking = match family {
            Family::Painting => add_anchor(&*self.bodies, family, key),
            _ => None,
        };
        let fall_flying = (base.synced().shared_flags & SHARED_FLAG_FALL_FLYING) != 0;
        let mut f = TrackFacts {
            id: base.id.get() as i32,
            kind: base.kind,
            position: tracking.unwrap_or(at.components()),
            entity_position: at.components(),
            velocity: base.velocity.components(),
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: 0.0,
            data: 0,
            on_ground: base.flags.contains(BaseFlags::ON_GROUND),
            vertical_collision: false,
            horizontal_collision: false,
            precise: false,
            stepped: false,
            improved_cart: false,
            fall_flying: false,
            acceleration: None,
            leash: None,
            sync: self.io.sync(key).expect("live entity has runtime bits"),
            in_ticking_range: self
                .inputs
                .ticking
                .in_entity_ticking_range((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4),
            spectator: false,
            watching: false,
            hidden: None,
            sync_hint: RowSyncHint::UNKNOWN,
        };
        let data_dirty = self.io.has_dirty_data(ServerOccupant::Entity(key));
        let bodies = &*self.bodies;
        match family {
            Family::Mob => {
                if let Some(m) = bodies.mobs.get(key) {
                    f.head_yaw = m.head_yaw;
                    f.fall_flying = self.mob_synced(key).is_some_and(|s| s.fall_flying());
                    f.stepped = true;
                    // HappyGhast.aiStep: precise while on a still timeout; its 0 -> >0 edge goes out at event time (`publish_happy_ghast_still_edge`).
                    f.precise = m.species() == Species::HappyGhast
                        && sunrise_sim::mobs::happy_ghast::on_still_timeout(m);
                    f.leash = self.mob_leash(key, m);
                    let attrs_dirty = m.extra.live.built().is_some_and(|l| !l.sync().is_empty());
                    f.sync_hint = RowSyncHint::known(
                        !self.scoped && m.effects_dirty,
                        data_dirty,
                        attrs_dirty,
                    );
                }
            }
            Family::Item => {
                if let Some(d) = bodies.items.get(key) {
                    (f.yaw, f.pitch) = (0.0, 0.0);
                    f.on_ground = d.ground.on_ground;
                    f.vertical_collision = d.vertical_collision;
                    f.horizontal_collision = d.ground.horizontal_collision;
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Orb => {
                if let Some(o) = bodies.orbs.get(key) {
                    (f.yaw, f.pitch) = (0.0, 0.0);
                    f.on_ground = o.ground.on_ground;
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Boat => {
                f.leash = bodies.boats.get(key).and_then(|b| self.boat_leash(b));
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Cart => {
                f.improved_cart = self.inputs.improved_carts;
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::ArmorStand => {
                if let Some(a) = bodies.armor_stands.get(key) {
                    f.head_yaw = a.head_yaw;
                    f.fall_flying = fall_flying;
                    let attrs_dirty = a.live.built().is_some_and(|l| !l.sync().is_empty());
                    f.sync_hint = RowSyncHint::known(false, data_dirty, attrs_dirty);
                }
            }
            Family::ItemFrame => {
                if let Some(frame) = bodies.item_frames.get(key) {
                    f.pitch = match frame.facing {
                        0 => 90.0,
                        1 => -90.0,
                        _ => 0.0,
                    };
                    f.yaw = match frame.facing {
                        2 => 180.0,
                        4 => 90.0,
                        5 => 270.0,
                        _ => 0.0,
                    };
                    f.data = i32::from(frame.facing);
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Painting => {
                if let Some(p) = bodies.paintings.get(key) {
                    f.yaw = f32::from(p.facing & 3) * 90.0;
                    f.data = [3, 4, 2, 5][usize::from(p.facing & 3)];
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Projectile => {
                if let Some(p) = bodies.projectiles.get(key) {
                    f.acceleration = p.is_hurting().then_some(p.acceleration);
                    f.data = self.owner_data(p.guest, p.owner);
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Trident => {
                if let Some(t) = bodies.tridents.get(key) {
                    f.data = self.owner_data(t.guest, Some(Who::Player));
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Falling => {
                if let Some(falling) = bodies.falling.get(key) {
                    f.data = falling.state.0 as i32;
                }
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Tnt => {
                f.precise = f.on_ground;
                f.sync_hint = RowSyncHint::known(false, data_dirty, false);
            }
            Family::Dragon => {
                f.pitch = 0.0;
                f.head_yaw = base.yaw;
                f.fall_flying = fall_flying;
                f.stepped = true;
            }
            Family::Other | Family::General => f.head_yaw = base.yaw,
            _ => {}
        }
        f
    }
}

impl TrackSource for LiveWorld<'_> {
    fn admitted_key(&self, k: RowKey) -> Option<EntityKey> {
        self.resolve(k)
    }

    fn identity(&self, k: RowKey) -> TrackIdentity<'_> {
        let (key, base) = self.live(k);
        let (custom_kind, general) = if let Some(row) = self.bodies.general.get(key) {
            let catalog = super::general::general_type_catalog();
            (
                Some(catalog.key(row.type_slot)),
                Some(catalog.tracking(row.type_slot)),
            )
        } else if kind_spec(base.kind).is_some() {
            (None, None)
        } else if self.bodies.mobs.contains(key) || self.bodies.projectiles.contains(key) {
            (mod_api::__private::entity_type_name(base.kind), None)
        } else {
            (self.bodies.others.get(key).map(|o| o.kind.as_str()), None)
        };
        TrackIdentity {
            uuid: base.uuid_u128(),
            custom_kind,
            general,
        }
    }

    fn facts(&self, k: RowKey) -> TrackFacts {
        let (key, base) = self.live(k);
        self.facts_of(key, base)
    }

    fn current_facts(&self, k: RowKey, admitted: Option<EntityKey>) -> Option<TrackFacts> {
        if self.resolve(k) != admitted {
            return None;
        }
        let (key, base) = self.live(k);
        Some(self.facts_of(key, base))
    }

    fn current_probe(&self, k: RowKey, admitted: Option<EntityKey>) -> Option<TrackProbe> {
        if self.resolve(k) != admitted {
            return None;
        }
        let (_, base) = self.live(k);
        Some(TrackProbe {
            id: base.id.get() as i32,
            kind: base.kind,
            entity_position: base.position().components(),
            spectator: false,
            watching: false,
            hidden: None,
        })
    }

    /// `Entity.updateDataBeforeSync`: a mob's `updateDirtyEffects` (see `turn.rs`).
    fn before_sync(&mut self, k: RowKey) -> RowDirt {
        let (key, _) = self.live(k);
        let attributes = match self.bodies.mobs.get_mut(key) {
            Some(m) => {
                if !self.scoped
                    && m.effects_dirty
                    && let Some(mut synced) = self.io.synced(ServerOccupant::Entity(key))
                {
                    sunrise_sim::mobs::turn::project_dirty_effects(m, &mut synced);
                }
                m.extra.live.built().is_some_and(|l| !l.sync().is_empty())
            }
            None => self
                .bodies
                .armor_stands
                .get(key)
                .and_then(|a| a.live.built())
                .is_some_and(|l| !l.sync().is_empty()),
        };
        RowDirt {
            data: self.io.has_dirty_data(ServerOccupant::Entity(key)),
            attributes,
        }
    }

    fn before_sync_with_facts(&mut self, k: RowKey, f: &TrackFacts) -> RowDirt {
        if let Some(dirt) = f.sync_hint.clean_effects_dirt() {
            #[cfg(debug_assertions)]
            {
                let actual = self.before_sync(k);
                debug_assert_eq!(actual, dirt, "K9 row {} sync_hint mismatch", k.id());
            }
            return dirt;
        }
        self.before_sync(k)
    }

    fn non_default(&self, k: RowKey, out: &mut Vec<DataEntry>) {
        let (key, _) = self.live(k);
        out.clear();
        self.io.pack_non_default(ServerOccupant::Entity(key), out);
    }

    /// `add.data`, a hanging entity's live block-anchored spawn, attributes and the leash holder; the hub adds equipment (`equipment_live`) and seats.
    fn pairing_live(&self, k: RowKey, out: &mut PairingInputs) {
        let (key, base) = self.live(k);
        let f = self.facts(k);
        out.add.data = if self.bodies.general.contains(key) {
            0
        } else {
            f.data
        };
        // `ClientboundAddEntityPacket(entity, data, pos)` reads the entity's live rotations and motion, not the tracker's last sent ones.
        if let Some(anchor) = add_anchor(&*self.bodies, track_family(&*self.bodies, key, base), key)
        {
            out.add.position = anchor;
            out.add.velocity = f.velocity;
            out.add.pitch = pack_degrees(f.pitch);
            out.add.yaw = pack_degrees(f.yaw);
            out.add.head_yaw = pack_degrees(f.head_yaw);
        }
        out.attributes.clear();
        if let Some(m) = self.bodies.mobs.get(key)
            && let Some(synced) = self.mob_synced(key)
        {
            super::lan_attributes::mob_attributes(
                &self.inputs.attributes,
                m,
                synced,
                &mut self.inputs.speeds.borrow_mut(),
                &mut out.attributes,
            );
        } else if let Some(a) = self.bodies.armor_stands.get(key) {
            super::lan_attributes::stand_attributes(
                &self.inputs.attributes,
                &a.live,
                &mut out.attributes,
            );
        }
        out.leash_holder = f.leash;
    }

    fn drain_dirty(&mut self, k: RowKey, dirt: RowDirt) -> DirtyBatch {
        if !dirt.any() {
            #[cfg(debug_assertions)]
            {
                let (key, _) = self.live(k);
                debug_assert!(
                    !self.io.has_dirty_data(ServerOccupant::Entity(key)),
                    "K9 row {} drained clean with dirty synched data",
                    k.id()
                );
                debug_assert!(
                    !self.attributes_dirty(key),
                    "K9 row {} drained clean with dirty attributes",
                    k.id()
                );
            }
            return DirtyBatch::default();
        }
        let (key, _) = self.live(k);
        let mut batch = DirtyBatch::default();
        self.io
            .drain_dirty_data(ServerOccupant::Entity(key), &mut batch.data);
        let bodies = &mut *self.bodies;
        let live = match bodies.mobs.get_mut(key) {
            Some(m) => m.extra.live.built_mut(),
            None => bodies
                .armor_stands
                .get_mut(key)
                .and_then(|a| a.live.built_mut()),
        };
        if let Some(live) = live {
            batch.attributes = super::lan_attributes::snapshot_dirty_attributes(live);
            super::lan_attributes::clear_dirty_attributes(live);
        }
        batch
    }

    fn take_cart_steps(&mut self, k: RowKey, out: &mut Vec<MinecartStep>) {
        let (key, _) = self.live(k);
        if let Some(cart) = self.bodies.carts.get_mut(key) {
            out.append(&mut cart.lerp_steps);
        }
    }

    fn ack_sync(&mut self, k: RowKey, bits: SyncBits) {
        let (key, _) = self.live(k);
        let acked = self.io.ack_sync(key, bits);
        debug_assert!(acked, "K9 row {} acked without runtime bits", k.id());
    }

    fn frame_map(&mut self, k: RowKey, out: &mut Vec<FrameMapPacket>) {
        let (key, _) = self.live(k);
        let Some(f) = self.bodies.item_frames.get(key) else {
            return;
        };
        let Some(id) = framed_map_id(f) else {
            return;
        };
        let framed = sunrise_gameplay_common::game::maps::Framed {
            pos: f.pos,
            facing: f.facing,
            id: k.id() as i32,
        };
        (self.frame_maps.as_mut())
            .expect("a pass that sends changes carries its frame maps")
            .tick(id, framed, out);
    }

    fn riding(&self) -> &dyn RidingLookup {
        self
    }
}

impl RidingLookup for LiveWorld<'_> {
    fn passengers(&self, vehicle: i32, out: &mut smallvec::SmallVec<[i32; 4]>) {
        RidingWire::new(&self.io, &self.inputs.riders).passengers(vehicle, out);
    }

    fn vehicle_of(&self, passenger: i32) -> Option<i32> {
        RidingWire::new(&self.io, &self.inputs.riders).vehicle_of(passenger)
    }
}

impl<'s> WorldTrackSource<'s> for LiveWorld<'s> {
    fn store_io(&mut self) -> &mut StoreTrackIo<'s> {
        &mut self.io
    }

    fn store_read(&self) -> &StoreTrackIo<'s> {
        &self.io
    }

    /// The slots `broadcast_living_equipment_changes` publishes for mobs, stands and the dragon, read and projected as it reads them.
    fn equipment_live(&self, k: RowKey, out: &mut Vec<(u8, Option<ItemStack>)>) {
        let (key, _) = self.live(k);
        out.clear();
        let bodies = &*self.bodies;
        if let Some(m) = bodies.mobs.get(key) {
            push_equipment(out, |slot| finalize::equipment_slot(m, slot));
        } else if let Some(a) = bodies.armor_stands.get(key) {
            push_equipment(out, |slot| {
                a.equipment.get(slot as usize).map(EquipmentRead::resident)
            });
        } else if let Some(d) = bodies.dragons.get(key) {
            push_equipment(out, |slot| {
                d.equipment.get(slot as usize).map(EquipmentRead::resident)
            });
        }
    }

    fn in_entity_ticking_range(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.inputs
            .ticking
            .in_entity_ticking_range(chunk_x, chunk_z)
    }
}

/// Appends each non-empty slot `read` gives, by `EquipmentSlot` ordinal (the wire's slot numbers).
fn push_equipment<'a>(
    out: &mut Vec<(u8, Option<ItemStack>)>,
    read: impl Fn(EquipmentSlot) -> Option<EquipmentRead<'a>>,
) {
    for slot in EquipmentSlot::ALL {
        if let Some(now) = read(slot) {
            out.push((slot as u8, Some(now.project().into_owned())));
        }
    }
}

impl ServerGame<'_> {
    /// The inputs a live K9 pass of the turn level reads, the host's speed scratch taken for it; None without a hub.
    pub(in crate::game::server_side) fn lan_live_inputs(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<LiveInputs> {
        self.live_inputs_in(lp, LiveScratch::default(), true)
    }

    /// The inputs of an add point's admission in the host's warm scratch, the hub's console rider refreshed first; unless `watched`, no guest is copied and the console rider is the only rider.
    fn lan_live_inputs_for_join(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        watched: bool,
    ) -> Option<LiveInputs> {
        let console_rider = self.console_rider_body(lp);
        let host = self.server.lan.as_mut()?;
        host.hub.console_rider = console_rider;
        let scratch = std::mem::take(&mut host.live_scratch);
        self.live_inputs_in(lp, scratch, watched)
    }

    /// [`LiveInputs`] built into `scratch`'s buffers: every guest and rider when `watched`, else only the hub's console rider.
    fn live_inputs_in(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        scratch: LiveScratch,
        watched: bool,
    ) -> Option<LiveInputs> {
        let improved_carts = self.minecart_improvements();
        let level = lp.lv.hub_level();
        let host = self.server.lan.as_mut()?;
        let LiveScratch {
            mut guests,
            mut riders,
        } = scratch;
        guests.clear();
        riders.clear();
        if watched {
            guests.extend(host.hub.guests.iter().map(|g| GuestWire {
                conn: g.conn,
                incarnation: g.incarnation(),
                uuid: g.uuid,
                entity_id: g.entity_id,
                here: host.hub.here(level, g),
            }));
            host.hub.fill_rider_wires(
                &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
                &mut riders,
            );
        } else {
            riders.extend(host.hub.console_rider);
        }
        let mut speeds = std::mem::take(&mut host.speeds);
        speeds.clear();
        Some(LiveInputs {
            ticking: lp.lv.chunk_ticking.tickets.levels(),
            guests,
            riders,
            attributes: self.common.motion.attributes().clone(),
            player_uuid: self.common.level.player_uuid,
            improved_carts,
            speeds: RefCell::new(speeds),
        })
    }

    /// Hands a finished pass's speed scratch back to the host.
    pub(in crate::game::server_side) fn lan_finish_live(&mut self, live: LiveWorld<'_>) {
        self.lan_keep_speeds(live.finish());
    }

    /// Hands a finished pass's speed scratch back to the host once the adapter that borrowed the game's maps is gone.
    pub(in crate::game::server_side) fn lan_keep_speeds(
        &mut self,
        mut speeds: super::lan_attributes::SpeedByType,
    ) {
        speeds.clear();
        if let Some(host) = self.server.lan.as_mut() {
            host.speeds = speeds;
        }
    }

    /// Hands an add point's scratch back to the host, cleared.
    fn lan_keep_join_scratch(
        &mut self,
        speeds: Option<super::lan_attributes::SpeedByType>,
        scratch: Option<LiveScratch>,
        mut rows: Vec<RowKey>,
    ) {
        if let Some(speeds) = speeds {
            self.lan_keep_speeds(speeds);
        }
        rows.clear();
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        host.join_rows = rows;
        if let Some(mut scratch) = scratch {
            scratch.guests.clear();
            scratch.riders.clear();
            host.live_scratch = scratch;
        }
    }

    /// `addEntity` at an add point (`addFreshEntity`) for live store entity `key`.
    pub(in crate::game) fn lan_add_joined(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.lan_add_joined_batch(lp, &[key]);
    }

    /// Admits a flow's tree in `getSelfAndPassengers` order (`addFreshEntityWithPassengers`), each tree root first; removed keys were never added, keys in inaccessible sections park.
    pub(in crate::game) fn lan_add_joined_batch(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &[EntityKey],
    ) {
        self.lan_add_joined_keys(lp, keys, JoinOrder::Trees);
    }

    /// Admits `keys` in the given order (a teleport's child-first `addDuringTeleport` arrivals).
    pub(in crate::game) fn lan_add_joined_in_order(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &[EntityKey],
    ) {
        self.lan_add_joined_keys(lp, keys, JoinOrder::Given);
    }

    /// Admits the live store entities whose ids this flow minted in `(after, next_entity]` (every id of the flow minted inside it), as one batch.
    pub(in crate::game) fn lan_add_joined_since(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        after: u32,
    ) {
        let next = self.server.next_entity;
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if !host
            .tracked_levels
            .contains_key(&lp.common.lv.store.instance())
        {
            return;
        }
        let mut keys = std::mem::take(&mut host.join_keys);
        keys.clear();
        let turn = &*lp;
        keys.extend((after.saturating_add(1)..=next).filter_map(|id| live_store_entity(turn, id)));
        self.lan_add_joined_batch(lp, &keys);
        keys.clear();
        if let Some(host) = self.server.lan.as_mut() {
            host.join_keys = keys;
        }
    }

    /// The add point's admission: rows (and, when a guest watches the level, pairings) into the level stream at rest, or into the open scope's journal.
    fn lan_add_joined_keys(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &[EntityKey],
        order: JoinOrder,
    ) {
        if let Some(now) = self.lan_defer_held_joins(lp, keys) {
            return self.lan_add_joined_keys(lp, &now, order);
        }
        let (rows, watched) = {
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            let Some(parked) = host.tracked_levels.get_mut(&lp.common.lv.store.instance()) else {
                return;
            };
            let mut rows = std::mem::take(&mut host.join_rows);
            rows.clear();
            classify_joins(lp, keys, order, &mut rows, parked);
            (rows, host.hub.level_has_watchers(lp.lv.hub_level()))
        };
        if rows.is_empty() {
            self.lan_keep_join_scratch(None, None, rows);
            return;
        }
        // Rows of an add point inside a host transaction journal with it, so an abort leaves no row.
        self.ensure_host_store_scope(lp);
        let inputs = self
            .lan_live_inputs_for_join(lp, watched)
            .expect("lan checked above");
        let level = lp.lv.hub_level();
        let host = self.server.lan.as_mut().expect("lan checked above");
        let (mut view, io, scoped) = lp.common.lv.store.split_for_join();
        let mut live = LiveWorld::new(io, &mut lp.common.lv.bodies, inputs).scoped(scoped);
        host.hub.admit_joined_in_store(
            level,
            &mut view,
            &mut live,
            &rows,
            watched,
            &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
        );
        let (speeds, scratch) = live.finish_join();
        if watched {
            for row in &rows {
                let paired = lp
                    .common
                    .lv
                    .store
                    .tracker()
                    .get(row.id())
                    .is_some_and(|tracked| !tracked.seen_by().is_empty());
                if let Some(key) = live_store_entity(lp, row.id()).filter(|_| paired) {
                    self.sync_mob_effects_after_pairing(lp, key);
                }
            }
        }
        self.lan_keep_join_scratch(Some(speeds), Some(scratch), rows);
    }

    /// An add point's `keys` less those whose join a transaction or a telling commit has yet to tell, each left to the tell of its fresh join (held now if a flush batch was to tell it), and the riders above them in the batch; None when none waits.
    fn lan_defer_held_joins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &[EntityKey],
    ) -> Option<smallvec::SmallVec<[EntityKey; 4]>> {
        if self.server.lan.is_none() || mod_api::__private::mods().is_empty() {
            return None;
        }
        let mut waiting: smallvec::SmallVec<[EntityKey; 4]> = smallvec::SmallVec::new();
        for &key in keys {
            let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            if self.defer_add_to_join(lp, key, id) {
                log::debug!(
                    "entity {id} pairs when its held join is told; its events before then are not sent"
                );
                waiting.push(key);
            }
        }
        if waiting.is_empty() {
            return None;
        }
        let riding = lp.common.lv.store.riding();
        let waits = |key: EntityKey| {
            let mut at = Some(ServerOccupant::Entity(key));
            while let Some(o) = at {
                if matches!(o, ServerOccupant::Entity(k) if waiting.contains(&k)) {
                    return true;
                }
                at = riding.vehicle_of(o);
            }
            false
        };
        Some(keys.iter().copied().filter(|&key| !waits(key)).collect())
    }

    /// The add point a held fresh join left to its tell (`pair_when_told`), now the tell kept `key`: `key` and the riders that waited with it, root first; a rider with a fresh join of its own in the commit is added at its own place in tell order.
    pub(in crate::game) fn lan_add_told(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let mut tree: smallvec::SmallVec<[EntityKey; 4]> = smallvec::smallvec![key];
        let mut next = 0;
        while let Some(&vehicle) = tree.get(next) {
            next += 1;
            let riding = lp.common.lv.store.riding();
            for &rider in riding.passengers_of(ServerOccupant::Entity(vehicle)) {
                let ServerOccupant::Entity(rider) = rider else {
                    continue;
                };
                let own = (lp.common.lv.store.base(rider))
                    .is_some_and(|base| self.common.fresh_join_held(&lp.common, base.id.get()));
                if !own {
                    tree.push(rider);
                }
            }
        }
        self.lan_add_joined_batch(lp, &tree);
    }

    /// `Entity.updateDataBeforeSync` in `sendPairingData` after pairing a cached snapshot: a mob's dirty effects projected through a journaled edit; inside a scope `effects_dirty` stays set, so a later sync re-projects identically after a rollback.
    fn sync_mob_effects_after_pairing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        if !lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .is_some_and(|m| m.effects_dirty)
        {
            return;
        }
        self.ensure_host_store_scope(lp);
        let pin = self.installed_level_pin(lp);
        let lv = &mut lp.common.lv;
        let scoped = lv.store.journal().is_open();
        let mut edit = lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin);
        let (Some(m), Some(mut synced)) = (
            lv.bodies.mobs.get_mut(key),
            edit.synced(ServerOccupant::Entity(key)),
        ) else {
            return;
        };
        sunrise_sim::mobs::turn::project_effect_slots(m, &mut synced);
        if !scoped {
            m.effects_dirty = false;
        }
    }

    /// `broadcastEntityEvent` (see `lan/containers.rs`) for a live store entity under LAN: the event enters its tracker stream at emission (journaled with an open transaction), ordered after its `Pair` and before its `Unpair`; false for players and without LAN.
    pub(in crate::game::server_side) fn route_tracked_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity_id: i32,
        event: i8,
    ) -> bool {
        if self.server.lan.is_none() {
            return false;
        }
        let Some(key) = u32::try_from(entity_id)
            .ok()
            .and_then(|id| live_store_entity(lp, id))
        else {
            return false;
        };
        let packet = play::Clientbound::EntityEvent(play::EntityEvent {
            id: entity_id,
            event,
        });
        self.lan_broadcast_tracked(lp, key, packet)
    }

    /// `ChunkMap.broadcast` (`sendToTrackingPlayers`) for live store entity `key` under LAN: `packet` enters the tracker stream for the viewers its row has paired (journaled with an open transaction); false without LAN.
    pub(in crate::game::server_side) fn lan_broadcast_tracked(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        packet: play::Clientbound,
    ) -> bool {
        if self.server.lan.is_none() {
            return false;
        }
        if self.has_open_transaction() {
            self.ensure_host_store_scope(lp);
        }
        lp.common.lv.store.broadcast_to_trackers(key, packet);
        true
    }
}

/// The live store entity (not a player) with wire id `id` in the turn level.
pub(in crate::game::server_side) fn live_store_entity(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    let store = &lp.common.lv.store;
    match store.by_id(mod_api::EntityId::new(id)?)? {
        ServerOccupant::Entity(key) => store
            .base(key)
            .is_some_and(|base| !base.is_removed())
            .then_some(key),
        ServerOccupant::Player(_) => None,
    }
}

/// Sorts an add point's `keys` into admitted rows (in `order`) and parked arrivals; a tree is visited once, from its root.
fn classify_joins(
    lp: &crate::game::server_side::ServerTurn,
    keys: &[EntityKey],
    order: JoinOrder,
    rows: &mut Vec<RowKey>,
    parked: &mut Vec<(EntityKey, u32)>,
) {
    let mut take = |key: EntityKey| {
        let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return;
        };
        if lp.common.lv.store.tracker().contains(id) {
            return;
        }
        match arrival(lp, key, id) {
            Arrival::Admit(row) => rows.push(row),
            Arrival::Park if !parked.contains(&(key, id)) => parked.push((key, id)),
            Arrival::Park | Arrival::Drop => {}
        }
    };
    let riding = lp.common.lv.store.riding();
    for (i, &key) in keys.iter().enumerate() {
        let me = ServerOccupant::Entity(key);
        if matches!(order, JoinOrder::Given)
            || !(riding.is_passenger(me) || riding.has_passengers(me))
        {
            take(key);
            continue;
        }
        let root = riding.root_of(me);
        if keys[..i]
            .iter()
            .any(|&k| riding.root_of(ServerOccupant::Entity(k)) == root)
        {
            continue;
        }
        self_and_passengers(riding, root, keys, &mut take);
    }
}

/// `getSelfAndPassengers` (see `game/world/persist.rs`) from `o`, depth first, calling `take` for each node among `keys`.
fn self_and_passengers(
    riding: &sunrise_sim::store::riding::RidingGraph<ServerOccupant>,
    o: ServerOccupant,
    keys: &[EntityKey],
    take: &mut impl FnMut(EntityKey),
) {
    if let ServerOccupant::Entity(key) = o
        && keys.contains(&key)
    {
        take(key);
    }
    for &passenger in riding.passengers_of(o) {
        self_and_passengers(riding, passenger, keys, take);
    }
}

/// The base tracking range a row would admit with (`base_range`): a mod's general type's, else its kind's; 0 means never tracked.
#[cfg(debug_assertions)]
fn lan_tracking_range(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> i32 {
    let lv = &lp.common.lv;
    match lv.bodies.general.get(key) {
        Some(row) => {
            super::general::general_type_catalog()
                .tracking(row.type_slot)
                .range
        }
        None => lv.store.base(key).map_or(0, |base| {
            i32::from(sunrise_sim::lan::track::settings_for_kind(base.kind).0)
        }),
    }
}

/// `addEntity` keys a delivery point still admits, in commit order: `parked` arrivals whose section became accessible, then every live entity when the level's tracker starts (`initial`); every other arrival was admitted at its add point. Released `Joined` notices are drained (debug builds check each was admitted).
pub(in crate::game::server_side) fn lan_admission_keys(
    lp: &mut crate::game::server_side::ServerTurn,
    initial: bool,
    parked: &mut Vec<(EntityKey, u32)>,
    out: &mut Vec<RowKey>,
) {
    out.clear();
    #[cfg(debug_assertions)]
    let joined: Vec<(EntityKey, u32)> = lp
        .common
        .lv
        .store
        .notices_mut()
        .drain_released()
        .filter_map(|notice| match notice {
            sunrise_sim::store::entity_store::Notice::Joined {
                at: ServerOccupant::Entity(key),
                id,
                ..
            } => Some((key, id.get())),
            _ => None,
        })
        .collect();
    #[cfg(not(debug_assertions))]
    lp.common
        .lv
        .store
        .notices_mut()
        .drain_released()
        .for_each(drop);
    let lp = &*lp;
    parked.retain(|&(key, id)| match arrival(lp, key, id) {
        Arrival::Admit(row) => {
            out.push(row);
            false
        }
        Arrival::Park => true,
        Arrival::Drop => false,
    });
    if initial {
        for (key, base) in lp.common.lv.store.iter_live_bases() {
            let id = base.id.get();
            match arrival(lp, key, id) {
                Arrival::Admit(row) => out.push(row),
                Arrival::Park => parked.push((key, id)),
                Arrival::Drop => {}
            }
        }
    }
    #[cfg(debug_assertions)]
    if !initial {
        for (key, id) in joined {
            let exempt = parked.iter().any(|&(k, _)| k == key)
                || out.iter().any(|row| row.id() == id)
                || lan_tracking_range(lp, key) == 0;
            debug_assert!(
                exempt
                    || !matches!(arrival(lp, key, id), Arrival::Admit(_))
                    || lp.common.lv.store.tracker().contains(id),
                "entity {id} joined with no ChunkMap.addEntity"
            );
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ServerGame<'_> {
    /// Runs `f` over the turn level's live K9 adapter and every store entity it may track, as the tracker reads them; None without a hub or at rest.
    pub fn with_lan_live<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut LiveWorld<'_>, &[RowKey]) -> R,
    ) -> Option<R> {
        let rest = lp.common.lv.store.level_at_rest()?;
        let keys: Vec<RowKey> = lp
            .common
            .lv
            .store
            .iter_live_bases()
            .filter_map(|(key, base)| match arrival(lp, key, base.id.get()) {
                Arrival::Admit(row) => Some(row),
                Arrival::Park | Arrival::Drop => None,
            })
            .collect();
        let inputs = self.lan_live_inputs(lp)?;
        let lv = &mut lp.common.lv;
        let (_, _, io) = lv.store.split_for_k9_pass(&rest);
        let mut live = LiveWorld::new(io, &mut lv.bodies, inputs);
        let out = f(&mut live, &keys);
        self.lan_finish_live(live);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_placement_and_decoded_id_commit_have_distinct_policies() {
        let mut next = 40;
        let candidate = candidate_entity_id(next);
        assert_eq!(next, 40);
        assert_eq!(candidate, 41);
        assert_eq!(commit_next_entity_id(&mut next), 41);
        assert_eq!(commit_next_entity_id(&mut next), 42);

        let mut next = 40;
        let decoded_id = candidate_entity_id(next);
        advance_entity_id_counter(&mut next);
        advance_entity_id_counter(&mut next);
        commit_decoded_entity_id(&mut next, decoded_id);
        assert_eq!(next, decoded_id);
    }

    fn last_projectile(lp: &crate::game::server_side::ServerTurn) -> (EntityKey, u32) {
        let key = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .map(|(key, _)| key)
            .last()
            .expect("one was admitted");
        (key, lp.common.lv.store.base(key).unwrap().id.get())
    }

    fn with_live<R>(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut LiveWorld<'_>) -> R,
    ) -> R {
        game.with_lan_live(lp, |live, _| f(live))
            .expect("a hub at rest")
    }

    /// A mob's tracked `on_ground` is its base `ON_GROUND` flag, whatever its body last recorded.
    #[test]
    #[ignore = "daily"]
    fn a_mobs_tracked_on_ground_follows_its_base_flag() {
        crate::game::native_guest_turn_tests::with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                game.summon_with_nbt(lp, "minecraft:pig", [3.0, 64.0, 5.0], "{NoAI:1b}")
                    .unwrap();
                let key = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, _)| key)
                    .last()
                    .unwrap();
                for on_ground in [true, false, true] {
                    game.edit_actor(lp, key, |actor| actor.set_on_ground(on_ground))
                        .unwrap();
                    let tracked = game
                        .with_lan_live(lp, |live, rows| {
                            let row = rows
                                .iter()
                                .find(|&&row| live.admitted_key(row) == Some(key));
                            row.map(|&row| live.facts(row).on_ground)
                        })
                        .expect("a hub at rest");
                    assert_eq!(tracked, Some(on_ground));
                }
            });
        });
    }

    /// #6916: non-default throwable items sync on entry 8 and reset to default when cleared.
    #[test]
    #[ignore = "daily"]
    fn a_throwables_own_item_is_sent_to_guests() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(module_path!(), "::a_throwables_own_item_is_sent_to_guests")
                .split_once("::")
                .unwrap()
                .1,
            "SUNRISE_THROWN_ITEM_SYNC_SERVER_CHILD",
            &["thrown-item"],
        ) {
            return;
        }
        use sunrise_protocol::{
            buf::Reader,
            entity_data::{Value, serializer},
            packets::play::Clientbound,
        };
        use sunrise_sim::lan::entity::{Entities, Tracker, Viewer};
        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["gameplay-facts.json"],
        ]);
        crate::game::native_guest_turn_tests::with_guests_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.with_turn(|game, lp| {
                crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                for kind in ["ender_pearl", "snowball", "egg"] {
                    let own = format!("minecraft:{kind}");
                    // `readAdditionalSaveData` always `setItem`s a copy, and `ItemStack` has no `equals`, so even the default item is non-default.
                    for (nbt, sent) in [
                        (r#"{Item:{id:"minecraft:diamond",count:1}}"#, "minecraft:diamond"),
                        ("{}", own.as_str()),
                    ] {
                        game.summon_with_nbt(lp, &own, [3.0, 64.0, 5.0], nbt).unwrap();
                        let (_, id) = last_projectile(lp);
                        let stack = game
                            .server
                            .lan
                            .as_mut()
                            .unwrap()
                            .hub
                            .stack(&Some(ItemStack::new(sent, 1)));
                        let key = TrackKey::Entity(TrackTag { id });
                        let mut meta = Vec::new();
                        with_live(game, lp, |live| live.non_default(key, &mut meta));
                        let item = meta
                            .iter()
                            .find(|entry| entry.index == 8)
                            .map(|entry| entry.to_wire());
                        let expected = Some((8, serializer::ITEM_STACK, Value::Item(stack)));
                        assert_eq!(item, expected, "{kind} {nbt}");
                    }
                }
                // Returning a tracked diamond pearl to a plain ender pearl emits a field-8 reset packet.
                game.summon_with_nbt(
                    lp,
                    "minecraft:ender_pearl",
                    [3.0, 64.0, 5.0],
                    r#"{Item:{id:"minecraft:diamond",count:1}}"#,
                )
                .unwrap();
                let (key, id) = last_projectile(lp);
                let pearl = game
                    .server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .stack(&Some(ItemStack::new("minecraft:ender_pearl", 1)));
                let mut level = Entities::default();
                let mut tracker = Tracker::default();
                let chunks = [(0, 0)].into_iter().collect();
                let present = [TrackKey::Entity(TrackTag { id })];
                let tick_once = |game: &mut crate::game::ServerGame<'_>,
                                 lp: &mut crate::game::server_side::ServerTurn,
                                 level: &mut Entities,
                                 tracker: &mut Tracker| {
                    let mut out = Vec::new();
                    with_live(game, lp, |live| {
                        let mut viewers = [Viewer {
                            entity_id: 12,
                            spectator: false,
                            permission: 0,
                            sunrise: false,
                            general_entity: false,
                            attachment_sender: None,
                            moved: false,
                            position: [3.0, 64.0, 5.0],
                            view_distance: 2,
                            chunks: &chunks,
                            sources: None,
                            far: &[],
                            tracker,
                            out: &mut out,
                        }];
                        level.tick(&present, live, &mut viewers, None, |_, _| Some(100));
                    });
                    out.iter()
                        .map(|body| {
                            let mut reader = Reader::new(body);
                            Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap()
                        })
                        .collect::<Vec<_>>()
                };
                let _ = tick_once(game, lp, &mut level, &mut tracker);
                let rest = lp.common.lv.store.level_at_rest().expect("no open edit");
                lp.common
                    .lv
                    .store
                    .clear_synced_dirty_at_rest(ServerOccupant::Entity(key), &rest);
                lp.common
                    .lv
                    .bodies
                    .projectiles
                    .get_mut(key)
                    .unwrap()
                    .set_thrown_item(Some(ItemStack::new("minecraft:ender_pearl", 1)));
                game.sync_projectile_slots(lp, key);
                let packets = tick_once(game, lp, &mut level, &mut tracker);
                let reset_sent = packets.iter().any(|pkt| {
                    matches!(
                        pkt,
                        Clientbound::SetEntityData(data)
                            if data.id == id as i32
                                && data.values.contains(&(8, serializer::ITEM_STACK, Value::Item(pearl.clone())))
                    )
                });
                assert!(
                    reset_sent,
                    "tracked pearl must broadcast field-8 reset to default"
                );
            });
        });
    }

    /// A template-declared mod mob and a mod thrown projectile have no table row: the tracker still files them as their body's family under their own type id.
    #[test]
    #[ignore = "daily"]
    fn a_mod_mob_and_a_mod_thrown_projectile_track_under_their_own_type_ids() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::a_mod_mob_and_a_mod_thrown_projectile_track_under_their_own_type_ids"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_MOD_TRACK_IDENTITY_CASE",
            &["identity"],
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = crate::game::native_entity_refs::tests::ruby_types_root(
            dir.path(),
            &[
                ("hound", r#"{"template":"minecraft:villager"}"#),
                (
                    "bolt",
                    r#"{"template":"minecraft:snowball","item":"ruby:gem","damage":2}"#,
                ),
            ],
        );
        crate::game::native_guest_turn_tests::with_guests_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.with_turn(|game, lp| {
                crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                game.summon_with_nbt(lp, "ruby:hound", [3.0, 64.0, 5.0], "{}")
                    .unwrap();
                let hound = lp.common.lv.bodies.mobs.iter().map(|(key, _)| key).last();
                let hound = hound.expect("the hound is a resident mob");
                game.summon_with_nbt(lp, "ruby:bolt", [3.0, 64.0, 5.0], "{}")
                    .unwrap();
                let (bolt, _) = last_projectile(lp);
                for (key, id, family) in [
                    (hound, "ruby:hound", Family::Mob),
                    (bolt, "ruby:bolt", Family::Projectile),
                ] {
                    let base = lp.common.lv.store.base(key).unwrap();
                    assert!(kind_spec(base.kind).is_none(), "{id} is past the table");
                    assert_eq!(
                        track_family(&lp.common.lv.bodies, key, base),
                        family,
                        "{id}"
                    );
                    let row = TrackKey::Entity(TrackTag { id: base.id.get() });
                    let tracked = with_live(game, lp, |live| {
                        let identity = live.identity(row);
                        (
                            identity.custom_kind.map(str::to_owned),
                            identity.general.is_none(),
                            sunrise_sim::lan::track::settings_for_kind(live.facts(row).kind),
                        )
                    });
                    assert_eq!(tracked.0.as_deref(), Some(id), "{id} names itself");
                    assert!(tracked.1, "{id} is not a general entity");
                    let template = if family == Family::Mob {
                        mod_api::__private::entity_types::VILLAGER
                    } else {
                        mod_api::__private::entity_types::SNOWBALL
                    };
                    assert_eq!(
                        tracked.2,
                        sunrise_sim::lan::track::settings_for_kind(template)
                    );
                }
            });
        });
    }
}
