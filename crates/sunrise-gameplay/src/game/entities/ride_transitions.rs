//! The one server riding transition layer: `ride_start`, `ride_stop`, `ride_eject` and `ride_input` are the only callers of the riding edit.
use super::actors::{ActorRef, ActorResolveError, Actors, Located};
use super::server_facts::ServerFacts;
use mod_api::{__private::entity_types as vt, EntityTypeKey};
use sunrise_sim::store::{
    entity_store::{ServerEdit, StoreView},
    level_lifetime::LevelInstance,
    occupant::ServerOccupant,
    riding::{RideRefusal, RideRules, RidingGraph},
    riding_authority::{
        ControlFacts, Side, accepts_passenger_kind, can_serialize_vehicle_kind, is_boat_kind,
        is_jumpable_mount_kind,
    },
};

#[allow(dead_code)]
const MAX_EJECTED: usize = 1024;

/// Why a ride starts; listeners see it on the mount veto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::game) enum RideCause {
    Interact,
    Command,
    Load,
    Transfer,
    Mod,
    MobGoal,
    Trap,
    VehiclePickup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::game) enum RideVeto {
    Allow,
    Veto,
}

/// The entity type of an occupant still admitted in `store`; players are `vt::PLAYER`.
pub(in crate::game) fn occupant_kind(
    store: &StoreView<'_, ServerOccupant>,
    o: ServerOccupant,
) -> Option<EntityTypeKey> {
    match o {
        ServerOccupant::Player(_) => Some(vt::PLAYER),
        ServerOccupant::Entity(key) => store.base(key).filter(|b| !b.is_removed()).map(|b| b.kind),
    }
}

const fn is_chest_boat_kind(kind: EntityTypeKey) -> bool {
    matches!(
        kind,
        vt::ACACIA_CHEST_BOAT
            | vt::BAMBOO_CHEST_RAFT
            | vt::BIRCH_CHEST_BOAT
            | vt::CHERRY_CHEST_BOAT
            | vt::DARK_OAK_CHEST_BOAT
            | vt::JUNGLE_CHEST_BOAT
            | vt::MANGROVE_CHEST_BOAT
            | vt::OAK_CHEST_BOAT
            | vt::PALE_OAK_CHEST_BOAT
            | vt::POPLAR_CHEST_BOAT
            | vt::SPRUCE_CHEST_BOAT
    )
}

/// The per-species answers of `Entity.startRiding`; the defaults are vanilla's.
pub(in crate::game) trait ServerRidePolicy {
    /// Vanilla `couldAcceptPassenger` and the server's `EntityType.canSerialize`.
    fn accepts_passengers(&self, kind: EntityTypeKey) -> bool {
        accepts_passenger_kind(kind) && can_serialize_vehicle_kind(kind)
    }

    /// Vanilla `Entity.canRide`'s species overrides; sneaking and `boardingCooldown` stay with the caller's interaction checks.
    fn can_ride(
        &self,
        store: &StoreView<'_, ServerOccupant>,
        rider: ServerOccupant,
        _vehicle: ServerOccupant,
    ) -> bool {
        occupant_kind(store, rider)
            .is_some_and(|kind| !matches!(kind, vt::WITHER | vt::ENDER_DRAGON | vt::WARDEN))
    }

    /// The seat count at which vanilla's `canAddPassenger` refuses another rider.
    fn max_passengers(&self, kind: EntityTypeKey) -> usize {
        if is_chest_boat_kind(kind) {
            return 1;
        }
        if is_boat_kind(kind) {
            return 2;
        }
        match kind {
            // Camel.canAddPassenger is `size() <= 2`.
            vt::CAMEL | vt::CAMEL_HUSK => 3,
            vt::HAPPY_GHAST => 4,
            vt::MARKER | vt::OMINOUS_ITEM_SPAWNER => 0,
            _ => 1,
        }
    }

    fn can_add_passenger(
        &self,
        store: &StoreView<'_, ServerOccupant>,
        graph: &RidingGraph<ServerOccupant>,
        vehicle: ServerOccupant,
        _rider: ServerOccupant,
    ) -> bool {
        occupant_kind(store, vehicle)
            .is_some_and(|kind| graph.seat_count(vehicle) < self.max_passengers(kind))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) struct VanillaRidePolicy;

impl ServerRidePolicy for VanillaRidePolicy {}

/// `RideRules` over one server level's admitted store, actors and ride policy.
pub(in crate::game) struct ServerRideRules<'a> {
    #[allow(dead_code)]
    level: LevelInstance,
    store: StoreView<'a, ServerOccupant>,
    actors: &'a dyn Actors,
    policy: &'a dyn ServerRidePolicy,
}

impl<'a> ServerRideRules<'a> {
    pub(in crate::game) fn new(
        level: LevelInstance,
        store: StoreView<'a, ServerOccupant>,
        actors: &'a dyn Actors,
        policy: &'a dyn ServerRidePolicy,
    ) -> Self {
        Self {
            level,
            store,
            actors,
            policy,
        }
    }

    #[allow(dead_code)]
    pub(in crate::game) const fn level(&self) -> LevelInstance {
        self.level
    }

    fn admitted(&self, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Entity(key) => self.store.is_live(key),
            ServerOccupant::Player(body) => {
                self.actors.mint_player_body(body.key) == Some(body)
                    && self.store.player_body(body).is_some()
            }
        }
    }
}

impl RideRules<ServerOccupant> for ServerRideRules<'_> {
    fn side(&self) -> Side {
        Side::Server
    }

    fn is_player(&self, o: ServerOccupant) -> bool {
        o.player().is_some()
    }

    fn same_level(&self, rider: ServerOccupant, vehicle: ServerOccupant) -> bool {
        self.admitted(rider) && self.admitted(vehicle)
    }

    fn accepts_passengers(&self, vehicle: ServerOccupant) -> bool {
        self.admitted(vehicle)
            && occupant_kind(&self.store, vehicle)
                .is_some_and(|kind| self.policy.accepts_passengers(kind))
    }

    fn can_ride(&self, rider: ServerOccupant, vehicle: ServerOccupant) -> bool {
        self.policy.can_ride(&self.store, rider, vehicle)
    }

    fn can_add_passenger(
        &self,
        graph: &RidingGraph<ServerOccupant>,
        vehicle: ServerOccupant,
        rider: ServerOccupant,
    ) -> bool {
        self.policy
            .can_add_passenger(&self.store, graph, vehicle, rider)
    }
}

/// `ServerRideRules` answers taken before the edit borrows the store mutably.
#[derive(Clone, Copy, Debug)]
struct DecidedRideRules {
    same_level: bool,
    accepts_passengers: bool,
    can_ride: bool,
    can_add_passenger: bool,
}

impl DecidedRideRules {
    fn decide(
        rules: &ServerRideRules<'_>,
        graph: &RidingGraph<ServerOccupant>,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
    ) -> Self {
        Self {
            same_level: rules.same_level(rider, vehicle),
            accepts_passengers: rules.accepts_passengers(vehicle),
            can_ride: rules.can_ride(rider, vehicle),
            can_add_passenger: rules.can_add_passenger(graph, vehicle, rider),
        }
    }
}

impl RideRules<ServerOccupant> for DecidedRideRules {
    fn side(&self) -> Side {
        Side::Server
    }

    fn is_player(&self, o: ServerOccupant) -> bool {
        o.player().is_some()
    }

    fn same_level(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
        self.same_level
    }

    fn accepts_passengers(&self, _vehicle: ServerOccupant) -> bool {
        self.accepts_passengers
    }

    fn can_ride(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
        self.can_ride
    }

    fn can_add_passenger(
        &self,
        _graph: &RidingGraph<ServerOccupant>,
        _vehicle: ServerOccupant,
        _rider: ServerOccupant,
    ) -> bool {
        self.can_add_passenger
    }
}

/// Whether `rider` directly controls the jumpable mount `vehicle` under `facts`.
pub(in crate::game) fn can_latch_jump(
    facts: &ServerFacts<'_>,
    graph: &RidingGraph<ServerOccupant>,
    rider: ServerOccupant,
    vehicle: ServerOccupant,
) -> bool {
    facts.is_admitted(vehicle)
        && graph.direct_controlled_vehicle(rider, facts) == Some(vehicle)
        && is_jumpable_mount_kind(facts.kind(vehicle))
}

/// The riding edit over one open `ServerEdit`, deciding with `ServerRideRules` before it writes.
pub(in crate::game) struct StoreRideEdit<'r, 'a> {
    edit: &'r mut ServerEdit<'a>,
    actors: &'r dyn Actors,
    policy: &'r dyn ServerRidePolicy,
}

impl<'r, 'a> StoreRideEdit<'r, 'a> {
    pub(in crate::game) fn new(
        edit: &'r mut ServerEdit<'a>,
        actors: &'r dyn Actors,
        policy: &'r dyn ServerRidePolicy,
    ) -> Self {
        Self {
            edit,
            actors,
            policy,
        }
    }

    pub(in crate::game) fn level(&self) -> LevelInstance {
        self.edit.lifetime().instance
    }

    /// `startRiding`'s checks with the rider still on any previous vehicle.
    #[allow(dead_code)]
    pub(in crate::game) fn preflight(
        &self,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<(), RideRefusal> {
        let view = self.edit.view();
        let rules = ServerRideRules::new(self.level(), view, self.actors, self.policy);
        view.riding()
            .preflight_start_riding(rider, vehicle, force, &rules)
    }

    /// Seats `rider` on `vehicle` and returns its seat index.
    pub(in crate::game) fn start_riding(
        &mut self,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<u16, RideRefusal> {
        let level = self.level();
        let decided = {
            let view = self.edit.view();
            let rules = ServerRideRules::new(level, view, self.actors, self.policy);
            DecidedRideRules::decide(&rules, view.riding(), rider, vehicle)
        };
        self.edit.start_riding(rider, vehicle, force, &decided)?;
        Ok(self
            .edit
            .view()
            .riding()
            .seat_of(rider)
            .expect("an attached rider has a seat"))
    }

    /// The vehicle and seat `rider` left, or `None` when it rode nothing.
    pub(in crate::game) fn stop_riding(
        &mut self,
        rider: ServerOccupant,
    ) -> Option<(ServerOccupant, u16)> {
        let riding = self.edit.view().riding();
        let vehicle = riding.vehicle_of(rider)?;
        let seat = riding.seat_of(rider)?;
        self.edit.stop_riding(rider).then_some((vehicle, seat))
    }

    #[allow(dead_code)]
    pub(in crate::game) fn eject_passengers(&mut self, vehicle: ServerOccupant) -> usize {
        self.edit.eject_passengers(vehicle)
    }

    /// Vanilla `START_RIDING_JUMP`: latches only when the pre-decided control check allowed it.
    pub(in crate::game) fn latch_jump(
        &mut self,
        vehicle: ServerOccupant,
        power: u8,
        controls: bool,
    ) -> bool {
        controls && self.edit.latch_jump(vehicle, power)
    }

    pub(in crate::game) fn take_jump(&mut self, vehicle: ServerOccupant) -> Option<u8> {
        self.edit.take_jump(vehicle)
    }
}

/// What the transition layer needs from the server: exact resolution, vetoes with no borrows held, and the riding edit.
pub(in crate::game) trait RideTransitionHost {
    fn resolve(&self, actor: ActorRef) -> Result<Located, ActorResolveError>;
    fn current_vehicle(
        &self,
        level: LevelInstance,
        occupant: ServerOccupant,
    ) -> Option<(ServerOccupant, ActorRef, u16)>;
    #[allow(dead_code)]
    fn last_passenger(&self, level: LevelInstance, vehicle: ServerOccupant) -> Option<ActorRef>;
    fn preflight_ride(
        &self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<(), RideRefusal>;
    fn fire_mount_veto(&mut self, rider: ActorRef, vehicle: ActorRef, cause: RideCause)
    -> RideVeto;
    fn fire_dismount_veto(&mut self, rider: ActorRef, vehicle: ActorRef) -> RideVeto;
    fn edit_start_riding(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
    ) -> Result<u16, RideRefusal>;
    fn edit_stop_riding(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
    ) -> Option<(ServerOccupant, u16)>;
    fn edit_latch_jump(
        &mut self,
        level: LevelInstance,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        power: u8,
    ) -> bool;
    fn edit_take_jump(&mut self, level: LevelInstance, vehicle: ServerOccupant) -> Option<u8>;
    /// K11.O §7.5: a committed start or stop between `rider` and `vehicle` may move the persisted owner of the trees they are in now.
    fn persisted_owner_changed(
        &mut self,
        level: LevelInstance,
        vehicle: ServerOccupant,
        rider: ServerOccupant,
    );
}

fn resolve_pair<H: RideTransitionHost + ?Sized>(
    host: &H,
    rider: ActorRef,
    vehicle: ActorRef,
) -> Result<(Located, Located), RideRefusal> {
    let r = host.resolve(rider).map_err(|_| RideRefusal::Disallowed)?;
    let v = host.resolve(vehicle).map_err(|_| RideRefusal::Disallowed)?;
    if r.part.is_some() || v.part.is_some() {
        return Err(RideRefusal::Disallowed);
    }
    if r.level != v.level {
        return Err(RideRefusal::DifferentLevel);
    }
    if r.at == v.at {
        return Err(RideRefusal::SelfRide);
    }
    Ok((r, v))
}

fn check_not_riding<H: RideTransitionHost + ?Sized>(
    host: &H,
    r: Located,
    v: Located,
) -> Result<(), RideRefusal> {
    match host.current_vehicle(r.level, r.at) {
        Some((now, _, _)) if now == v.at => Err(RideRefusal::AlreadyRiding),
        _ => Ok(()),
    }
}

/// Vanilla `startRiding`: checks, mount veto, re-resolve and recheck, stop any previous ride, attach.
pub(in crate::game) fn ride_start<H: RideTransitionHost + ?Sized>(
    host: &mut H,
    rider: ActorRef,
    vehicle: ActorRef,
    force: bool,
    cause: RideCause,
) -> Result<u16, RideRefusal> {
    let (r, v) = resolve_pair(host, rider, vehicle)?;
    check_not_riding(host, r, v)?;
    host.preflight_ride(r.level, r.at, v.at, force)?;
    if host.fire_mount_veto(rider, vehicle, cause) == RideVeto::Veto {
        return Err(RideRefusal::Vetoed);
    }
    let (r, v) = resolve_pair(host, rider, vehicle)?;
    check_not_riding(host, r, v)?;
    host.preflight_ride(r.level, r.at, v.at, force)?;
    let (r, v) = if host.current_vehicle(r.level, r.at).is_some() {
        ride_stop(host, rider, false)?;
        resolve_pair(host, rider, vehicle)?
    } else {
        (r, v)
    };
    let seat = host.edit_start_riding(r.level, r.at, v.at, force)?;
    host.persisted_owner_changed(r.level, v.at, r.at);
    Ok(seat)
}

/// Vanilla `stopRiding`: `Ok(false)` when the rider rides nothing or is gone, `Vetoed` when a listener keeps it seated.
pub(in crate::game) fn ride_stop<H: RideTransitionHost + ?Sized>(
    host: &mut H,
    rider: ActorRef,
    force: bool,
) -> Result<bool, RideRefusal> {
    let Ok(r) = host.resolve(rider) else {
        return Ok(false);
    };
    let Some((_, vehicle, _)) = host.current_vehicle(r.level, r.at) else {
        return Ok(false);
    };
    if !force && host.fire_dismount_veto(rider, vehicle) == RideVeto::Veto {
        return Err(RideRefusal::Vetoed);
    }
    let Ok(r) = host.resolve(rider) else {
        return Ok(false);
    };
    if host
        .current_vehicle(r.level, r.at)
        .is_none_or(|(_, now, _)| now != vehicle)
    {
        return Ok(false);
    }
    let Some((left, _)) = host.edit_stop_riding(r.level, r.at) else {
        return Ok(false);
    };
    host.persisted_owner_changed(r.level, left, r.at);
    Ok(true)
}

/// Vanilla `ejectPassengers`: the last seat leaves first; returns how many left.
#[allow(dead_code)]
pub(in crate::game) fn ride_eject<H: RideTransitionHost + ?Sized>(
    host: &mut H,
    vehicle: ActorRef,
) -> usize {
    let mut ejected = 0;
    while ejected < MAX_EJECTED {
        let Ok(v) = host.resolve(vehicle) else {
            break;
        };
        let Some(passenger) = host.last_passenger(v.level, v.at) else {
            break;
        };
        if ride_stop(host, passenger, true) != Ok(true) {
            break;
        }
        ejected += 1;
    }
    ejected
}

/// Latches a rider's jump input on its vehicle for the vehicle's own turn.
pub(in crate::game) fn ride_input<H: RideTransitionHost + ?Sized>(
    host: &mut H,
    rider: ActorRef,
    vehicle: ActorRef,
    jump_power: u8,
) -> bool {
    let Ok((r, v)) = resolve_pair(host, rider, vehicle) else {
        return false;
    };
    host.edit_latch_jump(r.level, r.at, v.at, jump_power)
}

/// The vehicle's turn consumes its latched jump once.
pub(in crate::game) fn ride_take_jump<H: RideTransitionHost + ?Sized>(
    host: &mut H,
    vehicle: ActorRef,
) -> Option<u8> {
    let v = host.resolve(vehicle).ok()?;
    if v.part.is_some() {
        return None;
    }
    host.edit_take_jump(v.level, v.at)
}
