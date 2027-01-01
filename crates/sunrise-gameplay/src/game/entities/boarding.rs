//! Server boarding: seats are read off the level's riding graph and every change goes through `ride_transitions`.
use super::actors::{ActorRef, ActorResolveError, Actors, Located};
use super::ride_transitions::{
    RideCause, RideTransitionHost, RideVeto, ServerRidePolicy, ServerRideRules, StoreRideEdit,
    VanillaRidePolicy, can_latch_jump, ride_eject, ride_input, ride_start, ride_stop,
    ride_take_jump,
};
use crate::game::ServerGame;
use crate::game::ordered_tick;
use crate::game::server_side::{
    ServerAtRef, ServerPlayer, entity_io,
    players::{Home, Players, turn_body_parts},
};
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey, PlayerRecord};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::CommonPlayer;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
use sunrise_sim::lan::{
    BodyParts, BodyState, PlayerBodies as _, PlayerKey, player_record::PlayerBody,
};
use sunrise_sim::store::{
    classes_generated::kind_spec,
    entity_store::StoreView,
    family::Family,
    level_lifetime::{LevelInstance, LevelPin, LevelRegistryPin as _},
    occupant::ServerOccupant,
    riding::RideRefusal,
    riding_authority::is_boat_kind,
};

/// The exact handle of an occupant still admitted in `store`.
fn occupant_actor(store: &StoreView<'_, ServerOccupant>, o: ServerOccupant) -> Option<ActorRef> {
    match o {
        ServerOccupant::Player(body) => Some(ActorRef::Player(body)),
        ServerOccupant::Entity(key) => store
            .base(key)
            .filter(|b| !b.is_removed())
            .map(|b| ActorRef::Entity(b.id)),
    }
}

/// Exact resolution of player bodies alone, which is all a riding edit asks while the store and directory are borrowed mutably.
struct PlayerBodyActors<'a> {
    players: &'a crate::game::server_side::players::Players,
    turn: &'a BodyState,
    level: LevelInstance,
}

impl PlayerBodyActors<'_> {
    /// The body state of record `key`: in its slot at rest, else the turn's box while it acts (the console when no guest does).
    fn body_state(&self, key: PlayerKey) -> Option<&BodyState> {
        if let Some(record) = self.players.get(key) {
            return Some(&record.common.player);
        }
        let in_turn = match self.players.actor() {
            Some(actor) => actor == key,
            None => key == PlayerKey::CONSOLE,
        };
        in_turn.then_some(self.turn)
    }
}

impl Actors for PlayerBodyActors<'_> {
    fn mint_by_wire(&self, _id: EntityId) -> Option<ActorRef> {
        None
    }

    fn mint_by_uuid(&self, _level: LevelInstance, _uuid: u128) -> Option<ActorRef> {
        None
    }

    fn resolve_exact(&self, actor: ActorRef) -> Result<Located, ActorResolveError> {
        match actor {
            ActorRef::Player(body) if self.mint_player_body(body.key) == Some(body) => {
                Ok(Located {
                    level: self.level,
                    at: ServerOccupant::Player(body),
                    part: None,
                })
            }
            ActorRef::Player(_) => Err(ActorResolveError::BodyReplaced),
            _ => Err(ActorResolveError::UnknownWire),
        }
    }

    fn resolve_player_record(&self, _record: PlayerRecord) -> Result<PlayerKey, ActorResolveError> {
        Err(ActorResolveError::RecordExpired)
    }

    fn mint_player_body(&self, key: PlayerKey) -> Option<PlayerBody> {
        let guard = self.body_state(key)?.current_guard()?;
        Some(PlayerBody { key, guard })
    }
}

/// Vanilla's answers, except that a player takes a mob rider: only `entity_ride_player` asks for it.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) struct PlayerVehicleRidePolicy;

impl ServerRidePolicy for PlayerVehicleRidePolicy {
    fn accepts_passengers(&self, kind: EntityTypeKey) -> bool {
        matches!(kind, vt::PLAYER) || VanillaRidePolicy.accepts_passengers(kind)
    }
}

/// `RideTransitionHost` over one server turn: exact resolution and vetoes read the game, edits open one pinned store edit.
struct ServerGameRideHost<'h, 'g> {
    game: &'h mut ServerGame<'g>,
    lp: &'h mut crate::game::server_side::ServerTurn,
    policy: &'static dyn ServerRidePolicy,
}

impl ServerGameRideHost<'_, '_> {
    fn with_ride_edit<R>(
        &mut self,
        level: LevelInstance,
        edit: impl FnOnce(&mut StoreRideEdit<'_, '_>) -> R,
    ) -> Result<R, RideRefusal> {
        if level != self.lp.common.lv.store.instance() {
            return Err(RideRefusal::DifferentLevel);
        }
        self.game.ensure_host_store_scope(self.lp);
        let pin = self
            .game
            .pin_level(level)
            .ok_or(RideRefusal::DifferentLevel)?;
        let actors = PlayerBodyActors {
            players: &self.game.server.players,
            turn: &self.lp.common.pl.player,
            level,
        };
        let mut open = self
            .lp
            .common
            .lv
            .store
            .edit_server_direct(self.game.server.levels.0.directory_mut(), pin);
        let mut ride = StoreRideEdit::new(&mut open, &actors, self.policy);
        Ok(edit(&mut ride))
    }

    /// An entity a handle has removed, or a transaction is about to: it reads as gone before the sweep takes its row.
    fn logically_removed(&self, at: ServerOccupant) -> bool {
        let Some(key) = at.entity_key() else {
            return false;
        };
        if ordered_tick::entity_removed(self.lp, key) {
            return true;
        }
        let Some(base) = self.lp.common.lv.store.base(key) else {
            return true;
        };
        store_family(base.kind).is_some()
            && self
                .game
                .side_server_resident_entity(self.lp, base.id.get())
                .is_none()
    }

    fn acts_as(&self, body: PlayerBody) -> bool {
        self.game.acting_player_occupant(self.lp) == Some(ServerOccupant::Player(body))
    }
}

impl RideTransitionHost for ServerGameRideHost<'_, '_> {
    fn resolve(&self, actor: ActorRef) -> Result<Located, ActorResolveError> {
        ServerAtRef {
            g: &*self.game,
            lp: &*self.lp,
        }
        .resolve_exact(actor)
    }

    fn current_vehicle(
        &self,
        level: LevelInstance,
        occupant: ServerOccupant,
    ) -> Option<(ServerOccupant, ActorRef, u16)> {
        if level != self.lp.common.lv.store.instance() {
            return None;
        }
        let view = self.lp.common.lv.store.view();
        let vehicle = view.riding().vehicle_of(occupant)?;
        let seat = view.riding().seat_of(occupant)?;
        Some((vehicle, occupant_actor(&view, vehicle)?, seat))
    }

    fn last_passenger(&self, level: LevelInstance, vehicle: ServerOccupant) -> Option<ActorRef> {
        if level != self.lp.common.lv.store.instance() {
            return None;
        }
        let view = self.lp.common.lv.store.view();
        let last = view.riding().passengers_of(vehicle).last().copied()?;
        occupant_actor(&view, last)
    }

    fn preflight_ride(
        &self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<(), RideRefusal> {
        if level != self.lp.common.lv.store.instance() {
            return Err(RideRefusal::DifferentLevel);
        }
        if [rider, vehicle]
            .into_iter()
            .any(|at| self.logically_removed(at))
        {
            return Err(RideRefusal::Disallowed);
        }
        let view = self.lp.common.lv.store.view();
        let actors = ServerAtRef {
            g: &*self.game,
            lp: &*self.lp,
        };
        let rules = ServerRideRules::new(level, view, &actors, self.policy);
        view.riding()
            .preflight_start_riding(rider, vehicle, force, &rules)
    }

    fn fire_mount_veto(
        &mut self,
        rider: ActorRef,
        vehicle: ActorRef,
        _cause: RideCause,
    ) -> RideVeto {
        let Some(vehicle_id) = self.game.actor_wire(vehicle) else {
            return RideVeto::Allow;
        };
        let allowed = match rider {
            ActorRef::Player(body) => {
                !self.acts_as(body) || self.game.native_may_board(self.lp, vehicle_id)
            }
            ActorRef::Entity(id) => {
                self.game
                    .native_mob_may_ride(self.lp, id.get(), vehicle_id, true)
            }
            ActorRef::Part { .. } => true,
        };
        if allowed {
            RideVeto::Allow
        } else {
            RideVeto::Veto
        }
    }

    fn fire_dismount_veto(&mut self, rider: ActorRef, vehicle: ActorRef) -> RideVeto {
        let Some(vehicle_id) = self.game.actor_wire(vehicle) else {
            return RideVeto::Allow;
        };
        let allowed = match rider {
            ActorRef::Player(body) => {
                !self.acts_as(body) || self.game.native_may_leave(self.lp, vehicle_id)
            }
            ActorRef::Entity(id) => {
                use sunrise_gameplay_common::game::commands_common::Target;
                let rider_id = id.get();
                let reentrant_removed = self
                    .lp
                    .common
                    .lv
                    .persist
                    .mount_notifications
                    .contains(&(rider_id, vehicle_id, false))
                    && (sunrise_gameplay_common::game::resident_memory::is_removal_pending(
                        &self.lp.common.lv.store,
                        &self.lp.common.lv.persist,
                        &Target::Boat(vehicle_id),
                    ) || sunrise_gameplay_common::game::resident_memory::is_removal_pending(
                        &self.lp.common.lv.store,
                        &self.lp.common.lv.persist,
                        &Target::Cart(vehicle_id),
                    ));
                reentrant_removed
                    || self
                        .game
                        .native_mob_may_ride(self.lp, rider_id, vehicle_id, false)
            }
            ActorRef::Part { .. } => true,
        };
        if allowed {
            RideVeto::Allow
        } else {
            RideVeto::Veto
        }
    }

    fn edit_start_riding(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<u16, RideRefusal> {
        let seat =
            self.with_ride_edit(level, |edit| edit.start_riding(rider, vehicle, force))??;
        if let ServerOccupant::Entity(key) = rider
            && let Some(m) = self.lp.common.lv.bodies.mobs.get_mut(key)
        {
            m.extra.passenger = true;
        }
        if level == self.lp.common.lv.store.instance()
            && seat == 0
            && let ServerOccupant::Entity(vkey) = vehicle
            && self.lp.common.lv.bodies.mobs.contains(vkey)
        {
            self.game
                .refresh_mob_rider(self.lp, vkey, sunrise_sim::sprint::Keys::default());
        }
        Ok(seat)
    }

    fn edit_stop_riding(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
    ) -> Option<(ServerOccupant, u16)> {
        let left = self
            .with_ride_edit(level, |edit| edit.stop_riding(rider))
            .ok()
            .flatten()?;
        if let ServerOccupant::Entity(key) = rider
            && let Some(m) = self.lp.common.lv.bodies.mobs.get_mut(key)
        {
            m.extra.passenger = false;
        }
        if level == self.lp.common.lv.store.instance()
            && left.1 == 0
            && let ServerOccupant::Entity(vkey) = left.0
            && self.lp.common.lv.bodies.mobs.contains(vkey)
        {
            self.game
                .refresh_mob_rider(self.lp, vkey, sunrise_sim::sprint::Keys::default());
        }
        Some(left)
    }

    fn persisted_owner_changed(
        &mut self,
        level: LevelInstance,
        vehicle: ServerOccupant,
        rider: ServerOccupant,
    ) {
        if level != self.lp.common.lv.store.instance() {
            return;
        }
        let riding = self.lp.common.lv.store.riding();
        let carries_player = rider.player().is_some()
            || riding.count_player_passengers(rider, |o| o.player().is_some()) > 0;
        if !carries_player {
            return;
        }
        let (vehicle_root, rider_root) = (riding.root_of(vehicle), riding.root_of(rider));
        entity_io::settle_vehicle_owner(self.game, self.lp, vehicle_root);
        if rider_root != vehicle_root {
            entity_io::settle_vehicle_owner(self.game, self.lp, rider_root);
        }
    }

    fn edit_latch_jump(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        power: u8,
    ) -> bool {
        if level != self.lp.common.lv.store.instance() {
            return false;
        }
        let controls = self.game.with_ride_facts(self.lp, |facts, graph| {
            can_latch_jump(facts, graph, rider, vehicle)
        });
        if !controls {
            return false;
        }
        self.with_ride_edit(level, |edit| edit.latch_jump(vehicle, power, controls))
            .unwrap_or(false)
    }

    fn edit_take_jump(&mut self, level: LevelInstance, vehicle: ServerOccupant) -> Option<u8> {
        self.with_ride_edit(level, |edit| edit.take_jump(vehicle))
            .ok()
            .flatten()
    }
}

/// What the non-player `id` rides, when it rides anything in this turn's level.
pub(in crate::game) fn non_player_vehicle_of(
    lp: &crate::game::server_side::ServerTurn,
    game: &ServerGame<'_>,
    id: u32,
) -> Option<u32> {
    game.seated_passenger_vehicle(lp, id)
}

impl ServerGame<'_> {
    /// A hold on the exact open instance, so a store edit cannot outlive its level.
    pub(in crate::game) fn pin_level(&self, level: LevelInstance) -> Option<LevelPin> {
        let lives = self.server.levels.0.lives();
        lives.pin(lives.lifetime(level)?).ok()
    }

    /// The exact handle of whatever holds wire id `wire` now, minted once at the ingress.
    pub(in crate::game) fn mint_wire_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        wire: u32,
    ) -> Option<ActorRef> {
        let id = EntityId::from_wire(wire as i32)?;
        ServerAtRef { g: self, lp }.mint_by_wire(id)
    }

    /// The occupant of this turn's level that wire id `wire` names now; none for a part or another level.
    pub(in crate::game) fn level_occupant(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        wire: u32,
    ) -> Option<ServerOccupant> {
        let actor = self.mint_wire_actor(lp, wire)?;
        let located = ServerAtRef { g: self, lp }.resolve_exact(actor).ok()?;
        (located.level == lp.common.lv.store.instance() && located.part.is_none())
            .then_some(located.at)
    }

    /// The wire id of an exact actor; none for a dragon part.
    pub(in crate::game) fn actor_wire(&self, actor: ActorRef) -> Option<u32> {
        match actor {
            ActorRef::Entity(id) => Some(id.get()),
            ActorRef::Player(body) => self
                .server
                .players
                .header(body.key)
                .and_then(|header| EntityId::from_wire(header.identity.entity_id))
                .map(EntityId::get),
            ActorRef::Part { .. } => None,
        }
    }

    /// The wire id of an occupant of this turn's level.
    pub(in crate::game) fn occupant_wire(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: ServerOccupant,
    ) -> Option<u32> {
        match o {
            ServerOccupant::Entity(key) => lp.common.lv.store.view().base(key).map(|b| b.id.get()),
            ServerOccupant::Player(body) => self.actor_wire(ActorRef::Player(body)),
        }
    }

    /// `Entity.passengers` of `vehicle`, first passenger first: each one's seat, wire id and whether it is a player.
    pub fn seated_passengers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> Vec<(i64, u32, bool)> {
        let Some(v) = self.level_occupant(lp, vehicle) else {
            return Vec::new();
        };
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(v)
            .iter()
            .enumerate()
            .filter_map(|(seat, &rider)| {
                Some((
                    seat as i64,
                    self.occupant_wire(lp, rider)?,
                    rider.player().is_some(),
                ))
            })
            .collect()
    }

    /// `Entity.isVehicle`: any kind of rider makes this a vehicle.
    pub fn has_seated_passengers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> bool {
        self.level_occupant(lp, vehicle)
            .is_some_and(|v| lp.common.lv.store.riding().has_passengers(v))
    }

    /// `getPassengers().size()`.
    pub fn seated_passenger_count(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> usize {
        self.level_occupant(lp, vehicle)
            .map_or(0, |v| lp.common.lv.store.riding().seat_count(v))
    }

    /// The player seats of `vehicle`, first seat first, until `matches` takes one.
    pub(in crate::game) fn any_player_passenger_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        mut matches: impl FnMut(i64, u32) -> bool,
    ) -> bool {
        let Some(v) = self.level_occupant(lp, vehicle) else {
            return false;
        };
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(v)
            .iter()
            .enumerate()
            .filter(|(_, rider)| rider.player().is_some())
            .any(|(seat, &rider)| {
                self.occupant_wire(lp, rider)
                    .is_some_and(|id| matches(seat as i64, id))
            })
    }

    /// The first rider of `vehicle`, or the rider seated directly after `after`.
    pub(in crate::game) fn next_passenger_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        after: Option<u32>,
    ) -> Option<u32> {
        let v = self.level_occupant(lp, vehicle)?;
        let mut riders = lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(v)
            .iter()
            .filter_map(|&rider| self.occupant_wire(lp, rider));
        match after {
            None => riders.next(),
            Some(after) => riders.skip_while(|&id| id != after).nth(1),
        }
    }

    /// The wire id of what `rider` sits on in this turn's level.
    pub(in crate::game) fn seated_passenger_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        rider: u32,
    ) -> Option<u32> {
        let vehicle = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(self.level_occupant(lp, rider)?)?;
        self.occupant_wire(lp, vehicle)
    }

    /// `Entity.positionRider` for the acting player: it sits on its mount's seat after the mount moves.
    pub fn position_rider(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(rider) = self.acting_player_occupant(lp) else {
            return;
        };
        let Some(vehicle) = lp.common.lv.store.riding().vehicle_of(rider) else {
            return;
        };
        let on_mob = vehicle
            .entity_key()
            .and_then(|key| lp.common.lv.store.base(key))
            .and_then(|base| kind_spec(base.kind))
            .is_some_and(|spec| spec.family == Family::Mob);
        if !on_mob {
            return;
        }
        let Some(seat) = self.server_passenger_riding_position(lp, vehicle, rider) else {
            return;
        };
        let riding = self.occupant_wire(lp, vehicle);
        let at = Vec3::new(seat.x, seat.y, seat.z);
        let first = self.common.posed_rider != riding;
        self.common.posed_rider = riding;
        if let Some(p) = lp.common.pl.player.as_mut() {
            let walk_previous = lp.pl.presence.previous_position;
            ride_tick_seat(
                &mut p.position,
                &mut p.velocity,
                &mut p.fall_distance,
                &mut self.common.previous_position,
                Vec3::new(walk_previous[0], walk_previous[1], walk_previous[2]),
                at,
                first,
            );
        }
    }

    /// The first seat's rider and whether it is a player.
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn first_seated_passenger(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> Option<(u32, bool)> {
        let v = self.level_occupant(lp, vehicle)?;
        let first = lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(v)
            .first()
            .copied()?;
        Some((self.occupant_wire(lp, first)?, first.player().is_some()))
    }

    /// `Entity.startRiding` for the acting player, then what its client hears of the seat.
    pub fn start_riding(&mut self, lp: &mut crate::game::server_side::ServerTurn, vehicle: u32) {
        let Some(ServerOccupant::Player(body)) = self.acting_player_occupant(lp) else {
            return;
        };
        let Some(vehicle_actor) = self.mint_wire_actor(lp, vehicle) else {
            return;
        };
        let started = self.start_riding_actor(
            lp,
            ActorRef::Player(body),
            vehicle_actor,
            false,
            RideCause::Interact,
        );
        if started.is_ok() {
            self.mounted_player(lp, vehicle);
        }
    }

    /// `Entity.startRiding` between two exact actors: the seat index `rider` took.
    pub(in crate::game) fn start_riding_actor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: ActorRef,
        vehicle: ActorRef,
        force: bool,
        cause: RideCause,
    ) -> Result<u16, RideRefusal> {
        self.start_riding_actor_with(lp, rider, vehicle, force, cause, &VanillaRidePolicy)
    }

    /// `start_riding_actor` under `policy`, which `entity_ride_player` sets to admit a player vehicle.
    pub(in crate::game) fn start_riding_actor_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: ActorRef,
        vehicle: ActorRef,
        force: bool,
        cause: RideCause,
        policy: &'static dyn ServerRidePolicy,
    ) -> Result<u16, RideRefusal> {
        let mut host = ServerGameRideHost {
            game: self,
            lp,
            policy,
        };
        ride_start(&mut host, rider, vehicle, force, cause)
    }

    /// `Entity.stopRiding` for `rider`: false when it rode nothing, `Vetoed` when a listener keeps it seated.
    pub fn stop_riding_actor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: ActorRef,
        force: bool,
    ) -> Result<bool, RideRefusal> {
        let mut host = ServerGameRideHost {
            game: self,
            lp,
            policy: &VanillaRidePolicy,
        };
        ride_stop(&mut host, rider, force)
    }

    /// The wire id of what player record `key` rides in `lp`'s level, whether parked or acting.
    pub(in crate::game) fn server_player_vehicle_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<u32> {
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let body = players.current_player_body(key)?;
        self.server_vehicle_id_of(lp, body)
    }

    /// `Entity.stopRiding` for the acting player through the riding transition layer.
    pub(in crate::game) fn stop_acting_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        force: bool,
    ) -> Result<bool, RideRefusal> {
        let Some(body) = self.server_acting_body(lp) else {
            return Ok(false);
        };
        self.stop_riding_actor(lp, ActorRef::Player(body), force)
    }

    /// `Entity.stopRiding` for player record `key` through the riding transition layer, whether parked or acting.
    pub(in crate::game) fn stop_player_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
        force: bool,
    ) -> Result<bool, RideRefusal> {
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let Some(body) = players.current_player_body(key) else {
            return Ok(false);
        };
        self.stop_riding_actor(lp, ActorRef::Player(body), force)
    }

    /// `Entity.ejectPassengers`: how many left, the last seat first.
    #[allow(dead_code)]
    pub(in crate::game) fn eject_passengers_actor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: ActorRef,
    ) -> usize {
        let mut host = ServerGameRideHost {
            game: self,
            lp,
            policy: &VanillaRidePolicy,
        };
        ride_eject(&mut host, vehicle)
    }

    /// Latches `rider`'s jump on the vehicle it directly controls, for that vehicle's own turn.
    pub(in crate::game) fn latch_riding_jump_actor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: ActorRef,
        vehicle: ActorRef,
        power: u8,
    ) -> bool {
        let mut host = ServerGameRideHost {
            game: self,
            lp,
            policy: &VanillaRidePolicy,
        };
        ride_input(&mut host, rider, vehicle, power)
    }

    /// The vehicle's turn takes its latched jump once.
    pub(in crate::game) fn take_riding_jump_actor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: ActorRef,
    ) -> Option<u8> {
        let mut host = ServerGameRideHost {
            game: self,
            lp,
            policy: &VanillaRidePolicy,
        };
        ride_take_jump(&mut host, vehicle)
    }

    /// `ServerPlayer.startRiding` once the acting player is on `vehicle`: `positionRider` seats it, then its client hears the seat as a teleport that keeps its look, the vehicle's effects and its passengers.
    pub(in crate::game) fn mounted_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) {
        let Some(rider) = self.acting_player_occupant(lp) else {
            return;
        };
        let Some(vehicle_at) = self.level_occupant(lp, vehicle) else {
            return;
        };
        let boat = vehicle_at
            .entity_key()
            .and_then(|key| lp.common.lv.store.view().base(key))
            .is_some_and(|base| !base.is_removed() && is_boat_kind(base.kind));
        let seat = if boat {
            Some(self.position_boat_player(lp, vehicle))
        } else {
            self.player_passenger_seat(lp, vehicle_at, rider)
        };
        let Some(p) = lp.common.pl.player.as_mut() else {
            return;
        };
        // `teleportSetPosition` to the seat with `Vec3.ZERO`: no motion, and the seat as the old position.
        if let Some(at) = seat {
            p.position = at;
            self.common.previous_position = at;
        }
        p.velocity = Vec3::ZERO;
        let at = p.position;
        let Some(conn) = self.server.players.actor_conn() else {
            return;
        };
        let seat = [at.x, at.y, at.z];
        let effects: Vec<_> = vehicle_at
            .entity_key()
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .map(|m| m.extra.effects.iter().map(|e| m.active_effect(e)).collect())
            .unwrap_or_default();
        let passengers = self.passenger_order(lp, vehicle);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        host.hub
            .teleport_rider(i, seat, [false; 3], true, &mut players);
        for e in &effects {
            host.hub.send_entity_effect(i, vehicle as i32, e, false);
        }
        host.hub.send_to(
            conn,
            &sunrise_protocol::packets::play::Clientbound::SetPassengers(
                sunrise_protocol::packets::play::SetPassengers {
                    vehicle: vehicle as i32,
                    passengers: passengers.into_iter().map(|id| id as i32).collect(),
                },
            ),
        );
    }

    /// `addPassenger` for the mob `id`, linked to its vehicle just now: it sits on the vehicle's seat.
    pub fn seat_mob(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        let Some(rider) = self.level_occupant(lp, id) else {
            return;
        };
        let Some(vehicle) = lp.common.lv.store.riding().vehicle_of(rider) else {
            return;
        };
        self.position_passenger(lp, vehicle, rider);
    }

    /// The riding half of a single conversion once `to` is admitted: `from`'s first passenger moves onto `to`, then `to` takes `from`'s place on its vehicle.
    pub(in crate::game) fn convert_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from: u32,
        to: u32,
    ) {
        let (Some(from_at), Some(to_actor)) =
            (self.level_occupant(lp, from), self.mint_wire_actor(lp, to))
        else {
            return;
        };
        let (from_actor, passenger, vehicle) = {
            let view = lp.common.lv.store.view();
            let riding = view.riding();
            let passenger = riding
                .first_passenger(from_at)
                .and_then(|o| Some((o, occupant_actor(&view, o)?)));
            let vehicle = riding
                .vehicle_of(from_at)
                .and_then(|o| occupant_actor(&view, o));
            (occupant_actor(&view, from_at), passenger, vehicle)
        };
        if let Some((rider_at, rider)) = passenger {
            let _ = self.stop_riding_actor(lp, rider, false);
            if let Some(m) = rider_at
                .entity_key()
                .and_then(|key| lp.common.lv.bodies.mobs.get_mut(key))
            {
                m.extra.boarding_cooldown = 0;
            }
            let _ = self.start_riding_actor(lp, rider, to_actor, false, RideCause::MobGoal);
        }
        if let (Some(from_actor), Some(vehicle)) = (from_actor, vehicle) {
            let _ = self.stop_riding_actor(lp, from_actor, false);
            let _ = self.start_riding_actor(lp, to_actor, vehicle, false, RideCause::MobGoal);
        }
    }

    /// The `startRiding` calls a finalizeSpawn made, in order, once both ends of each are admitted; a rider already on its vehicle is refused as `AlreadyRiding`.
    pub(in crate::game) fn seat_pending_rides(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rides: &[sunrise_sim::mobs::finalize::PendingRide],
    ) {
        for ride in rides {
            let (Some(rider), Some(vehicle)) = (
                self.mint_wire_actor(lp, ride.rider),
                self.mint_wire_actor(lp, ride.vehicle),
            ) else {
                continue;
            };
            let _ = self.start_riding_actor(lp, rider, vehicle, true, RideCause::Load);
        }
    }

    /// `Entity.positionRider` for one seated occupant, at `tickPassenger` time: it takes its seat on `vehicle`.
    pub(in crate::game) fn position_passenger(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: ServerOccupant,
        rider: ServerOccupant,
    ) {
        if let ServerOccupant::Player(body) = rider {
            if let Some(at) = self.player_passenger_seat(lp, vehicle, rider) {
                self.seat_player_body(lp, body.key, at);
            }
            return;
        }
        let Some(at) = self.server_passenger_riding_position(lp, vehicle, rider) else {
            return;
        };
        self.place_riders(lp, &[(rider, Vec3::new(at.x, at.y, at.z))]);
    }

    /// The seat a player passenger takes on `vehicle`: a boat's own, else the vehicle type's override or the shared seat math.
    fn player_passenger_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: ServerOccupant,
        rider: ServerOccupant,
    ) -> Option<Vec3> {
        use sunrise_gameplay_common::game::native_hooks::rider_position::GameHooks as _;
        let vehicle_key = vehicle.entity_key();
        let boat = vehicle_key
            .and_then(|key| lp.common.lv.store.view().base(key))
            .is_some_and(|base| !base.is_removed() && is_boat_kind(base.kind));
        if boat {
            let vehicle_wire = self.occupant_wire(lp, vehicle)?;
            if let Some(rider_wire) = self.occupant_wire(lp, rider) {
                return Some(self.server_boat_seat_of(lp, vehicle_wire, rider_wire));
            }
        } else if let Some(slot) = vehicle_key.and_then(|key| self.general_type_slot(lp, key))
            && let (Some(vehicle_wire), Some(rider_wire)) = (
                self.occupant_wire(lp, vehicle),
                self.occupant_wire(lp, rider),
            )
            && let Some(at) = self.rider_position_override(lp, slot, vehicle_wire, rider_wire)
        {
            return Some(at);
        }
        self.server_passenger_riding_position(lp, vehicle, rider)
            .map(|at| Vec3::new(at.x, at.y, at.z))
    }

    /// Moves player `key`'s body to `at`, keeping the place it left as its previous position.
    fn seat_player_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
        at: Vec3,
    ) {
        seat_live_body(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
            key,
            [at.x, at.y, at.z],
        );
    }
}

/// Player `key`'s live body: the turn boxes while its record is in the turn (the console at rest included), else its slot.
fn live_body<'a>(
    players: &'a mut Players,
    common: &'a mut CommonPlayer,
    server: &'a mut ServerPlayer,
    key: PlayerKey,
) -> Option<BodyParts<'a>> {
    if players.home(key) == Home::Turn {
        return Some(turn_body_parts(common, server));
    }
    players.body_parts(key)
}

/// Moves `key`'s live body to `at`, keeping the place it left as its previous position; false when it has no live body.
fn seat_live_body(
    players: &mut Players,
    common: &mut CommonPlayer,
    server: &mut ServerPlayer,
    key: PlayerKey,
    at: [f64; 3],
) -> bool {
    let Some(mut body) = live_body(players, common, server, key) else {
        return false;
    };
    body.presence.previous_position = body.body.view().position();
    body.body.set_position(at);
    true
}

/// `rideTick` for a seated player: velocity and fall distance reset every tick; when the walk already seated it, sync `previous` from `walk_previous`.
fn ride_tick_seat(
    position: &mut Vec3,
    velocity: &mut Vec3,
    fall_distance: &mut f64,
    previous: &mut Vec3,
    walk_previous: Vec3,
    at: Vec3,
    first: bool,
) {
    if first {
        *previous = at;
        *position = at;
    } else if *position != at {
        *previous = *position;
        *position = at;
    } else {
        *previous = walk_previous;
    }
    *velocity = Vec3::ZERO;
    *fall_distance = 0.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;
    use sunrise_sim::lan::player_record::BodyGuard;
    use sunrise_sim::store::{
        key::EntityKey,
        riding::{RideRules, RidingGraph},
        riding_authority::Side,
    };

    struct AllowAll;

    impl RideRules<ServerOccupant> for AllowAll {
        fn side(&self) -> Side {
            Side::Server
        }

        fn is_player(&self, o: ServerOccupant) -> bool {
            o.player().is_some()
        }

        fn same_level(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn accepts_passengers(&self, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn can_ride(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn can_add_passenger(
            &self,
            _graph: &RidingGraph<ServerOccupant>,
            _vehicle: ServerOccupant,
            _rider: ServerOccupant,
        ) -> bool {
            true
        }
    }

    struct MockHost {
        level: LevelInstance,
        graph: RidingGraph<ServerOccupant>,
        actors: Vec<(ActorRef, ServerOccupant)>,
        mount_veto: RideVeto,
        dismount_veto: RideVeto,
        dismount_vetoes: usize,
        leave_on_mount_veto: Option<ServerOccupant>,
        stopped: Vec<(ServerOccupant, u16)>,
    }

    fn entity(n: u32) -> (ActorRef, ServerOccupant) {
        (
            ActorRef::Entity(EntityId::new(n).unwrap()),
            ServerOccupant::Entity(EntityKey::from_parts(n, 1)),
        )
    }

    fn player() -> (ActorRef, ServerOccupant) {
        let body = PlayerBody {
            key: PlayerKey::from_parts(0, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        (ActorRef::Player(body), ServerOccupant::Player(body))
    }

    impl MockHost {
        fn new(actors: &[(ActorRef, ServerOccupant)]) -> Self {
            Self {
                level: LevelInstance::FIRST,
                graph: RidingGraph::new(),
                actors: actors.to_vec(),
                mount_veto: RideVeto::Allow,
                dismount_veto: RideVeto::Allow,
                dismount_vetoes: 0,
                leave_on_mount_veto: None,
                stopped: Vec::new(),
            }
        }

        fn actor_of(&self, o: ServerOccupant) -> ActorRef {
            self.actors.iter().find(|(_, at)| *at == o).unwrap().0
        }

        fn seated(&self, vehicle: ServerOccupant) -> Vec<ServerOccupant> {
            self.graph.passengers_of(vehicle).to_vec()
        }
    }

    impl RideTransitionHost for MockHost {
        fn resolve(&self, actor: ActorRef) -> Result<Located, ActorResolveError> {
            self.actors
                .iter()
                .find(|(a, _)| *a == actor)
                .map(|&(_, at)| Located {
                    level: self.level,
                    at,
                    part: None,
                })
                .ok_or(ActorResolveError::UnknownWire)
        }

        fn current_vehicle(
            &self,
            _level: LevelInstance,
            occupant: ServerOccupant,
        ) -> Option<(ServerOccupant, ActorRef, u16)> {
            let vehicle = self.graph.vehicle_of(occupant)?;
            Some((
                vehicle,
                self.actor_of(vehicle),
                self.graph.seat_of(occupant)?,
            ))
        }

        fn last_passenger(
            &self,
            _level: LevelInstance,
            vehicle: ServerOccupant,
        ) -> Option<ActorRef> {
            let last = self.graph.passengers_of(vehicle).last().copied()?;
            Some(self.actor_of(last))
        }

        fn preflight_ride(
            &self,
            _level: LevelInstance,
            rider: ServerOccupant,
            vehicle: ServerOccupant,
            force: bool,
        ) -> Result<(), RideRefusal> {
            self.graph
                .preflight_start_riding(rider, vehicle, force, &AllowAll)
        }

        fn fire_mount_veto(
            &mut self,
            _rider: ActorRef,
            _vehicle: ActorRef,
            _cause: RideCause,
        ) -> RideVeto {
            if let Some(leaving) = self.leave_on_mount_veto.take() {
                self.graph.stop_riding(leaving);
            }
            self.mount_veto
        }

        fn fire_dismount_veto(&mut self, _rider: ActorRef, _vehicle: ActorRef) -> RideVeto {
            self.dismount_vetoes += 1;
            self.dismount_veto
        }

        fn edit_start_riding(
            &mut self,
            _level: LevelInstance,
            rider: ServerOccupant,
            vehicle: ServerOccupant,
            force: bool,
        ) -> Result<u16, RideRefusal> {
            self.graph.start_riding(rider, vehicle, force, &AllowAll)?;
            Ok(self.graph.seat_of(rider).unwrap())
        }

        fn edit_stop_riding(
            &mut self,
            _level: LevelInstance,
            rider: ServerOccupant,
        ) -> Option<(ServerOccupant, u16)> {
            let undo = self.graph.stop_riding(rider)?;
            let was = undo.was?;
            self.stopped.push((rider, was.1));
            Some(was)
        }

        fn persisted_owner_changed(
            &mut self,
            _level: LevelInstance,
            _vehicle: ServerOccupant,
            _rider: ServerOccupant,
        ) {
        }

        fn edit_latch_jump(
            &mut self,
            _level: LevelInstance,
            _rider: ServerOccupant,
            vehicle: ServerOccupant,
            power: u8,
        ) -> bool {
            self.graph.latch_jump(vehicle, power)
        }

        fn edit_take_jump(&mut self, _level: LevelInstance, vehicle: ServerOccupant) -> Option<u8> {
            self.graph.take_jump(vehicle)
        }
    }

    #[test]
    fn seats_follow_boarding_order() {
        let (boat, boat_at) = entity(1);
        let (first, first_at) = entity(2);
        let (second, second_at) = entity(3);
        let mut host = MockHost::new(&[(boat, boat_at), (first, first_at), (second, second_at)]);
        assert_eq!(
            ride_start(&mut host, first, boat, false, RideCause::MobGoal),
            Ok(0)
        );
        assert_eq!(
            ride_start(&mut host, second, boat, false, RideCause::MobGoal),
            Ok(1)
        );
        assert_eq!(host.seated(boat_at), vec![first_at, second_at]);
        assert_eq!(host.graph.seat_of(second_at), Some(1));
    }

    #[test]
    fn a_player_boards_ahead_of_a_mob_first_passenger_on_the_server() {
        let (boat, boat_at) = entity(1);
        let (mob, mob_at) = entity(2);
        let (rider, rider_at) = player();
        let mut host = MockHost::new(&[(boat, boat_at), (mob, mob_at), (rider, rider_at)]);
        ride_start(&mut host, mob, boat, false, RideCause::MobGoal).unwrap();
        assert_eq!(
            ride_start(&mut host, rider, boat, false, RideCause::Interact),
            Ok(0)
        );
        assert_eq!(host.seated(boat_at), vec![rider_at, mob_at]);
        assert_eq!(
            host.graph.passengers_of(boat_at).first().copied(),
            Some(rider_at)
        );
        assert_eq!(host.graph.seat_of(mob_at), Some(1));
    }

    #[test]
    fn a_mount_veto_keeps_the_rider_off() {
        let (boat, boat_at) = entity(1);
        let (mob, mob_at) = entity(2);
        let mut host = MockHost::new(&[(boat, boat_at), (mob, mob_at)]);
        host.mount_veto = RideVeto::Veto;
        assert_eq!(
            ride_start(&mut host, mob, boat, false, RideCause::Command),
            Err(RideRefusal::Vetoed)
        );
        assert_eq!(host.graph.vehicle_of(mob_at), None);
        assert!(host.seated(boat_at).is_empty());
    }

    #[test]
    fn a_new_ride_stops_the_previous_one_first() {
        let (first, first_at) = entity(1);
        let (second, second_at) = entity(2);
        let (mob, mob_at) = entity(3);
        let mut host = MockHost::new(&[(first, first_at), (second, second_at), (mob, mob_at)]);
        ride_start(&mut host, mob, first, false, RideCause::MobGoal).unwrap();
        host.stopped.clear();
        assert_eq!(
            ride_start(&mut host, mob, second, false, RideCause::MobGoal),
            Ok(0)
        );
        assert_eq!(host.dismount_vetoes, 1);
        assert_eq!(host.stopped, vec![(mob_at, 0)]);
        assert!(host.seated(first_at).is_empty());
        assert_eq!(host.seated(second_at), vec![mob_at]);
        assert_eq!(host.graph.vehicle_of(mob_at), Some(second_at));
    }

    #[test]
    fn a_listener_that_dismounts_the_previous_vehicle_is_not_stopped_twice() {
        let (first, first_at) = entity(1);
        let (second, second_at) = entity(2);
        let (mob, mob_at) = entity(3);
        let mut host = MockHost::new(&[(first, first_at), (second, second_at), (mob, mob_at)]);
        ride_start(&mut host, mob, first, false, RideCause::MobGoal).unwrap();
        host.stopped.clear();
        host.leave_on_mount_veto = Some(mob_at);
        assert_eq!(
            ride_start(&mut host, mob, second, false, RideCause::MobGoal),
            Ok(0)
        );
        assert_eq!(host.dismount_vetoes, 0);
        assert!(host.stopped.is_empty());
        assert_eq!(host.graph.vehicle_of(mob_at), Some(second_at));
    }

    #[test]
    fn a_dismount_veto_keeps_a_rider_seated_unless_forced() {
        let (boat, boat_at) = entity(1);
        let (mob, mob_at) = entity(2);
        let mut host = MockHost::new(&[(boat, boat_at), (mob, mob_at)]);
        ride_start(&mut host, mob, boat, false, RideCause::MobGoal).unwrap();
        host.dismount_veto = RideVeto::Veto;
        assert_eq!(ride_stop(&mut host, mob, false), Err(RideRefusal::Vetoed));
        assert_eq!(host.graph.vehicle_of(mob_at), Some(boat_at));
        assert_eq!(ride_stop(&mut host, mob, true), Ok(true));
        assert_eq!(host.graph.vehicle_of(mob_at), None);
        assert_eq!(ride_stop(&mut host, mob, true), Ok(false));
    }

    #[test]
    fn eject_removes_the_last_seat_first() {
        let (boat, boat_at) = entity(1);
        let riders = [entity(2), entity(3), entity(4)];
        let mut all = vec![(boat, boat_at)];
        all.extend(riders);
        let mut host = MockHost::new(&all);
        for (rider, _) in riders {
            ride_start(&mut host, rider, boat, true, RideCause::Load).unwrap();
        }
        host.stopped.clear();
        assert_eq!(ride_eject(&mut host, boat), 3);
        assert_eq!(
            host.stopped,
            vec![(riders[2].1, 2), (riders[1].1, 1), (riders[0].1, 0)]
        );
        assert!(host.seated(boat_at).is_empty());
    }

    #[test]
    fn a_jump_latches_once_and_only_while_ridden() {
        let (horse, horse_at) = entity(1);
        let (rider, rider_at) = player();
        let mut host = MockHost::new(&[(horse, horse_at), (rider, rider_at)]);
        assert!(!ride_input(&mut host, rider, horse, 50));
        ride_start(&mut host, rider, horse, false, RideCause::Interact).unwrap();
        assert!(!ride_input(&mut host, rider, horse, 0));
        assert!(ride_input(&mut host, rider, horse, 250));
        assert_eq!(ride_take_jump(&mut host, horse), Some(100));
        assert_eq!(ride_take_jump(&mut host, horse), None);
    }

    #[test]
    fn the_controller_leaving_clears_the_jump_latch() {
        let (horse, horse_at) = entity(1);
        let (rider, rider_at) = player();
        let mut host = MockHost::new(&[(horse, horse_at), (rider, rider_at)]);
        ride_start(&mut host, rider, horse, false, RideCause::Interact).unwrap();
        assert!(ride_input(&mut host, rider, horse, 40));
        assert_eq!(ride_stop(&mut host, rider, true), Ok(true));
        assert_eq!(ride_take_jump(&mut host, horse), None);
    }

    #[test]
    fn the_console_at_rest_is_seated_through_the_turn_boxes() {
        let mut players = Players::new();
        let mut record = crate::game::server_side::players::PlayerRecord::default();
        let (common, server) = (&mut record.common, &mut record.server);
        assert_eq!(players.actor(), None);
        assert!(players.body_parts(PlayerKey::CONSOLE).is_none());
        let left = [1.0, 64.0, 2.0];
        live_body(&mut players, common, server, PlayerKey::CONSOLE)
            .unwrap()
            .body
            .set_position(left);
        let seat = [4.5, 65.0, -3.5];
        assert!(seat_live_body(
            &mut players,
            common,
            server,
            PlayerKey::CONSOLE,
            seat
        ));
        let body = live_body(&mut players, common, server, PlayerKey::CONSOLE).unwrap();
        assert_eq!(body.body.view().position(), seat);
        assert_eq!(body.presence.previous_position, left);
    }

    #[test]
    fn a_ride_tick_resets_motion_even_when_the_walk_already_seated_the_rider() {
        let at = Vec3::new(2.0, 70.0, 5.0);
        let mut position = at;
        let mut velocity = Vec3::new(0.0, -0.8, 0.3);
        let mut fall_distance = 4.5;
        let mut previous = Vec3::new(9.0, 9.0, 9.0);
        ride_tick_seat(
            &mut position,
            &mut velocity,
            &mut fall_distance,
            &mut previous,
            Vec3::new(0.0, 70.0, 0.0),
            at,
            true,
        );
        assert_eq!((position, velocity, fall_distance), (at, Vec3::ZERO, 0.0));
        assert_eq!(previous, at);
    }

    #[test]
    fn a_ride_tick_keeps_the_walks_previous_position_and_moves_a_rider_it_missed() {
        let at = Vec3::new(2.0, 70.0, 5.0);
        let walked = Vec3::new(1.0, 70.0, 5.0);
        let stale = Vec3::new(0.0, 70.0, 0.0);
        let mut previous = stale;
        let (mut position, mut velocity, mut fall_distance) = (at, Vec3::new(1.0, 0.0, 0.0), 1.0);
        ride_tick_seat(
            &mut position,
            &mut velocity,
            &mut fall_distance,
            &mut previous,
            walked,
            at,
            false,
        );
        assert_eq!(
            (previous, velocity, fall_distance),
            (walked, Vec3::ZERO, 0.0)
        );
        let mut position = walked;
        ride_tick_seat(
            &mut position,
            &mut velocity,
            &mut fall_distance,
            &mut previous,
            stale,
            at,
            false,
        );
        assert_eq!((position, previous), (at, walked));
    }
}
