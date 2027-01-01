use super::column::OccupantKey;
use super::key::{EntityKey, Occupant};
use super::occupant::{ClientOccupant, ServerOccupant};
pub use super::riding_authority as authority;
use super::riding_authority::{ControlFacts, RidingView, Side};
use crate::fast_hash::FxHashMap;
use crate::turn_changes::{
    ChangeDomain, ChangeReason, CheckedRevision, RevisionStamp, TurnChanges,
};

const MAX_RIDE_DEPTH: usize = 1024;
const MAX_JUMP_POWER: u8 = 100;
const MAX_PENDING_RIDE_CHANGES: usize = 4096;

const fn no_passengers<'a, O>() -> &'a [O] {
    &[]
}

/// An occupant's address in the graph: entity occupants index a slot, every other occupant takes the side map.
pub trait RideAddress: Occupant {
    fn entity_slot(self) -> Option<u32>;
}

impl RideAddress for EntityKey {
    fn entity_slot(self) -> Option<u32> {
        Some(self.slot())
    }
}

impl RideAddress for ServerOccupant {
    fn entity_slot(self) -> Option<u32> {
        self.entity_key().map(EntityKey::slot)
    }
}

impl RideAddress for ClientOccupant {
    fn entity_slot(self) -> Option<u32> {
        Some(self.key().slot())
    }
}

/// Why a ride was refused; `Vetoed` is raised by the transition layer after a listener refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RideRefusal {
    SelfRide,
    Cycle,
    AlreadyRiding,
    DifferentLevel,
    Disallowed,
    Vetoed,
}

/// The per-family and per-species answers `Entity.startRiding` asks before the graph attaches an edge.
pub trait RideRules<O: RideAddress> {
    fn side(&self) -> Side;
    fn is_player(&self, o: O) -> bool;
    fn same_level(&self, rider: O, vehicle: O) -> bool;
    /// `couldAcceptPassenger` and, on the server, `EntityType.canSerialize`; asked even when forced.
    fn accepts_passengers(&self, vehicle: O) -> bool;
    /// `Entity.canRide(vehicle)`; skipped when forced.
    fn can_ride(&self, rider: O, vehicle: O) -> bool;
    /// `Entity.canAddPassenger(rider)` over the vehicle's current seats; skipped when forced.
    fn can_add_passenger(&self, graph: &RidingGraph<O>, vehicle: O, rider: O) -> bool;
}

/// What input turns latch for a vehicle's own turn to consume.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RideState {
    pending_jump: Option<u8>,
}

impl RideState {
    pub const fn new(pending_jump: Option<u8>) -> Self {
        Self { pending_jump }
    }

    pub const fn pending_jump(self) -> Option<u8> {
        self.pending_jump
    }
}

/// The exact inverse of one ride edit: the rider's previous vehicle and seat, and any latch cleared by a controller change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RideUndo<O> {
    pub rider: O,
    pub was: Option<(O, u16)>,
    pub state: Option<RideState>,
}

impl<O> RideUndo<O> {
    pub const fn was_state(&self) -> Option<RideState> {
        self.state
    }
}

/// One occupant whose riding facts (vehicle, seat, root, passengers or control latch) changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RidingChange<O> {
    pub occupant: O,
    pub reason: ChangeReason,
}

#[derive(Clone, Copy, Debug)]
struct UpSlot<O> {
    owner: O,
    vehicle: O,
}

#[derive(Clone, Debug)]
struct DownSlot<O> {
    owner: Option<O>,
    passengers: Vec<O>,
}

impl<O> Default for DownSlot<O> {
    fn default() -> Self {
        Self {
            owner: None,
            passengers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct Links<O> {
    vehicle: Option<O>,
    passengers: Vec<O>,
}

impl<O> Default for Links<O> {
    fn default() -> Self {
        Self {
            vehicle: None,
            passengers: Vec::new(),
        }
    }
}

/// Who rides whom in one level: ordered seats per vehicle, one vehicle per rider, exact key generation checked.
#[derive(Clone, Debug)]
pub struct RidingGraph<O: RideAddress> {
    up: Vec<Option<UpSlot<O>>>,
    down: Vec<DownSlot<O>>,
    other: FxHashMap<O, Links<O>>,
    state: FxHashMap<O, RideState>,
    revision: CheckedRevision,
    speculative: CheckedRevision,
    frames: Vec<bool>,
    pending: Vec<RidingChange<O>>,
    pending_overflowed: bool,
}

impl<O: RideAddress> Default for RidingGraph<O> {
    fn default() -> Self {
        Self {
            up: Vec::new(),
            down: Vec::new(),
            other: FxHashMap::default(),
            state: FxHashMap::default(),
            revision: CheckedRevision::new(),
            speculative: CheckedRevision::new(),
            frames: Vec::new(),
            pending: Vec::new(),
            pending_overflowed: false,
        }
    }
}

impl<O: RideAddress> RidingGraph<O> {
    pub fn new() -> Self {
        Self::default()
    }

    fn up_of(&self, o: O) -> Option<O> {
        match o.entity_slot() {
            Some(slot) => self
                .up
                .get(slot as usize)
                .copied()
                .flatten()
                .filter(|entry| entry.owner == o)
                .map(|entry| entry.vehicle),
            None => self.other.get(&o).and_then(|links| links.vehicle),
        }
    }

    fn down_of(&self, o: O) -> &[O] {
        match o.entity_slot() {
            Some(slot) => self
                .down
                .get(slot as usize)
                .filter(|entry| entry.owner == Some(o))
                .map_or_else(no_passengers, |entry| entry.passengers.as_slice()),
            None => self
                .other
                .get(&o)
                .map_or_else(no_passengers, |links| links.passengers.as_slice()),
        }
    }

    fn set_up(&mut self, o: O, vehicle: Option<O>) {
        match o.entity_slot() {
            Some(slot) => {
                let slot = slot as usize;
                if let Some(vehicle) = vehicle {
                    if slot >= self.up.len() {
                        self.up.resize(slot + 1, None);
                    }
                    self.up[slot] = Some(UpSlot { owner: o, vehicle });
                } else if let Some(entry) = self.up.get_mut(slot)
                    && entry.is_some_and(|u| u.owner == o)
                {
                    *entry = None;
                }
            }
            None => {
                if vehicle.is_none() && !self.other.contains_key(&o) {
                    return;
                }
                self.other.entry(o).or_default().vehicle = vehicle;
                self.prune(o);
            }
        }
    }

    fn passengers_mut(&mut self, o: O) -> &mut Vec<O> {
        match o.entity_slot() {
            Some(slot) => {
                let slot = slot as usize;
                if slot >= self.down.len() {
                    self.down.resize_with(slot + 1, DownSlot::default);
                }
                let entry = &mut self.down[slot];
                if entry.owner != Some(o) {
                    entry.passengers.clear();
                    entry.owner = Some(o);
                }
                &mut entry.passengers
            }
            None => &mut self.other.entry(o).or_default().passengers,
        }
    }

    fn prune(&mut self, o: O) {
        match o.entity_slot() {
            Some(slot) => {
                if let Some(entry) = self.down.get_mut(slot as usize)
                    && entry.owner == Some(o)
                    && entry.passengers.is_empty()
                {
                    entry.owner = None;
                }
            }
            None => {
                if self
                    .other
                    .get(&o)
                    .is_some_and(|links| links.vehicle.is_none() && links.passengers.is_empty())
                {
                    self.other.remove(&o);
                }
            }
        }
    }

    pub fn vehicle_of(&self, rider: O) -> Option<O> {
        self.up_of(rider)
    }

    pub fn passengers_of(&self, vehicle: O) -> &[O] {
        self.down_of(vehicle)
    }

    pub fn first_passenger(&self, vehicle: O) -> Option<O> {
        self.down_of(vehicle).first().copied()
    }

    pub fn is_passenger(&self, rider: O) -> bool {
        self.up_of(rider).is_some()
    }

    pub fn has_passengers(&self, vehicle: O) -> bool {
        !self.down_of(vehicle).is_empty()
    }

    /// The rider's index among its vehicle's passengers.
    pub fn seat_of(&self, rider: O) -> Option<u16> {
        let vehicle = self.up_of(rider)?;
        self.down_of(vehicle)
            .iter()
            .position(|&p| p == rider)
            .map(|seat| seat as u16)
    }

    pub fn root_of(&self, o: O) -> O {
        authority::root_vehicle(self, o)
    }

    /// Vanilla `hasIndirectPassenger`: `candidate` rides `vehicle` through any number of vehicles.
    pub fn has_indirect_passenger(&self, vehicle: O, candidate: O) -> bool {
        let mut cur = candidate;
        for _ in 0..MAX_RIDE_DEPTH {
            match self.up_of(cur) {
                Some(parent) if parent == vehicle => return true,
                Some(parent) => cur = parent,
                None => return false,
            }
        }
        false
    }

    /// Vanilla `getIndirectPassengers`: every rider below `root`, each before its own passengers, seat order.
    pub fn all_passengers_preorder(&self, root: O) -> Vec<O> {
        let mut out = Vec::new();
        let mut stack: Vec<O> = self.down_of(root).iter().rev().copied().collect();
        while let Some(o) = stack.pop() {
            out.push(o);
            stack.extend(self.down_of(o).iter().rev().copied());
        }
        out
    }

    /// Vanilla `startRiding`'s checks with `rider` still on any previous vehicle, which the transition stops first.
    pub fn preflight_start_riding(
        &self,
        rider: O,
        vehicle: O,
        force: bool,
        rules: &dyn RideRules<O>,
    ) -> Result<(), RideRefusal> {
        if rider == vehicle {
            return Err(RideRefusal::SelfRide);
        }
        if !rules.same_level(rider, vehicle) {
            return Err(RideRefusal::DifferentLevel);
        }
        if self.up_of(rider) == Some(vehicle) {
            return Err(RideRefusal::AlreadyRiding);
        }
        self.check_attach(rider, vehicle, force, rules)
    }

    fn check_attach(
        &self,
        rider: O,
        vehicle: O,
        force: bool,
        rules: &dyn RideRules<O>,
    ) -> Result<(), RideRefusal> {
        if !rules.accepts_passengers(vehicle) {
            return Err(RideRefusal::Disallowed);
        }
        let mut cur = vehicle;
        let mut depth = 0;
        while let Some(parent) = self.up_of(cur) {
            if parent == rider || depth >= MAX_RIDE_DEPTH {
                return Err(RideRefusal::Cycle);
            }
            cur = parent;
            depth += 1;
        }
        let permitted = force
            || (rules.can_ride(rider, vehicle) && rules.can_add_passenger(self, vehicle, rider));
        if permitted {
            Ok(())
        } else {
            Err(RideRefusal::Disallowed)
        }
    }

    /// Vanilla `startRiding` after its checks: seats `rider` on `vehicle`, a player ahead of a non-player first passenger on the server.
    pub fn start_riding(
        &mut self,
        rider: O,
        vehicle: O,
        force: bool,
        rules: &dyn RideRules<O>,
    ) -> Result<RideUndo<O>, RideRefusal> {
        if rider == vehicle {
            return Err(RideRefusal::SelfRide);
        }
        if !rules.same_level(rider, vehicle) {
            return Err(RideRefusal::DifferentLevel);
        }
        if self.up_of(rider).is_some() {
            return Err(RideRefusal::AlreadyRiding);
        }
        self.check_attach(rider, vehicle, force, rules)?;
        let ahead = matches!(rules.side(), Side::Server)
            && rules.is_player(rider)
            && self
                .first_passenger(vehicle)
                .is_some_and(|first| !rules.is_player(first));
        let seats = self.passengers_mut(vehicle);
        if ahead {
            seats.insert(0, rider);
        } else {
            seats.push(rider);
        }
        self.set_up(rider, Some(vehicle));
        let state = if ahead {
            self.state.remove(&vehicle)
        } else {
            None
        };
        self.note_edge(rider, vehicle, ChangeReason::RideAttach);
        if state.is_some() {
            self.note_control(vehicle);
        }
        self.touched();
        Ok(RideUndo {
            rider,
            was: None,
            state,
        })
    }

    /// Vanilla `stopRiding`: `None` when `rider` rides nothing; clears pending jump latch when seat 0 leaves or vehicle empties.
    pub fn stop_riding(&mut self, rider: O) -> Option<RideUndo<O>> {
        let vehicle = self.up_of(rider)?;
        let seat = self.seat_of(rider);
        debug_assert!(seat.is_some(), "an up edge always has its seat");
        if let Some(seat) = seat {
            self.passengers_mut(vehicle).remove(usize::from(seat));
        }
        self.set_up(rider, None);
        self.prune(vehicle);
        let controller_changed = seat == Some(0) || self.down_of(vehicle).is_empty();
        let state = if controller_changed {
            self.state.remove(&vehicle)
        } else {
            None
        };
        self.note_edge(rider, vehicle, ChangeReason::RideDetach);
        if state.is_some() {
            self.note_control(vehicle);
        }
        self.touched();
        Some(RideUndo {
            rider,
            was: Some((vehicle, seat.unwrap_or(0))),
            state,
        })
    }

    /// Vanilla `ejectPassengers`: the last seat leaves first.
    pub fn eject_passengers(&mut self, vehicle: O) -> Vec<RideUndo<O>> {
        let mut undos = Vec::new();
        while let Some(last) = self.down_of(vehicle).last().copied() {
            match self.stop_riding(last) {
                Some(undo) => undos.push(undo),
                None => break,
            }
        }
        undos
    }

    /// Removes `o` from the graph as a vehicle and as a rider; apply the undos in reverse to restore it.
    pub fn detach_all(&mut self, o: O) -> Vec<RideUndo<O>> {
        let mut undos = self.eject_passengers(o);
        undos.extend(self.stop_riding(o));
        undos
    }

    /// Applies the inverse of one edit; a journal applies its entries newest first.
    pub fn undo(&mut self, undo: RideUndo<O>) {
        let prev_vehicle = self.up_of(undo.rider);
        self.stop_riding(undo.rider);
        match undo.was {
            Some((vehicle, seat)) => {
                let seats = self.passengers_mut(vehicle);
                let at = usize::from(seat).min(seats.len());
                seats.insert(at, undo.rider);
                self.set_up(undo.rider, Some(vehicle));
                self.note_edge(undo.rider, vehicle, ChangeReason::RideReseat);
                if let Some(state) = undo.state {
                    self.state.insert(vehicle, state);
                    self.note_control(vehicle);
                }
            }
            None => {
                if let (Some(vehicle), Some(state)) = (prev_vehicle, undo.state) {
                    self.state.insert(vehicle, state);
                    self.note_control(vehicle);
                }
            }
        }
        self.touched();
    }

    pub fn ride_state(&self, vehicle: O) -> RideState {
        self.state.get(&vehicle).copied().unwrap_or_default()
    }

    pub fn ride_state_raw(&self, vehicle: O) -> Option<RideState> {
        self.state.get(&vehicle).copied()
    }

    pub fn restore_ride_state(&mut self, vehicle: O, was: Option<RideState>) {
        if self.state.get(&vehicle).copied() == was {
            return;
        }
        match was {
            Some(state) => {
                self.state.insert(vehicle, state);
            }
            None => {
                self.state.remove(&vehicle);
            }
        }
        self.note_control(vehicle);
        self.touched();
    }

    /// Latches a jump power from an input turn; false for zero power or a vehicle with no rider.
    pub fn latch_jump(&mut self, vehicle: O, power: u8) -> bool {
        if power == 0 || !self.has_passengers(vehicle) {
            return false;
        }
        self.state.entry(vehicle).or_default().pending_jump = Some(power.min(MAX_JUMP_POWER));
        self.note_control(vehicle);
        self.touched();
        true
    }

    /// The vehicle's own turn consumes the latch once.
    pub fn take_jump(&mut self, vehicle: O) -> Option<u8> {
        let power = self.state.get_mut(&vehicle)?.pending_jump.take();
        self.state.remove(&vehicle);
        self.note_control(vehicle);
        self.touched();
        power
    }

    pub fn controlling(&self, vehicle: O, facts: &dyn ControlFacts<O>) -> Option<O> {
        authority::controlling(self, vehicle, facts)
    }

    pub fn controlled_root(&self, rider: O, facts: &dyn ControlFacts<O>) -> Option<O> {
        authority::controlled_root(self, rider, facts)
    }

    /// Vanilla `getControlledVehicle`: the rider's own vehicle when it controls it, never the root.
    pub fn direct_controlled_vehicle(&self, rider: O, facts: &dyn ControlFacts<O>) -> Option<O> {
        authority::direct_controlled_vehicle(self, rider, facts)
    }

    /// Vanilla `getIndirectPassengersStream().filter(Player).count()` without allocating.
    pub fn count_player_passengers(&self, root: O, is_player: impl Fn(O) -> bool) -> usize {
        let mut count = 0;
        let mut next = self.first_passenger(root);
        while let Some(o) = next {
            if is_player(o) {
                count += 1;
            }
            next = self.next_preorder(root, o);
        }
        count
    }

    fn next_preorder(&self, root: O, o: O) -> Option<O> {
        if let Some(first) = self.first_passenger(o) {
            return Some(first);
        }
        let mut cur = o;
        for _ in 0..MAX_RIDE_DEPTH {
            if cur == root {
                return None;
            }
            let parent = self.up_of(cur)?;
            let seat = usize::from(self.seat_of(cur)?);
            if let Some(&sibling) = self.down_of(parent).get(seat + 1) {
                return Some(sibling);
            }
            cur = parent;
        }
        None
    }

    pub fn seat_count(&self, vehicle: O) -> usize {
        self.down_of(vehicle).len()
    }

    /// Advances once per settled topology or control-latch change: at rest, or when the root frame that made it commits.
    pub fn revision(&self) -> RevisionStamp {
        self.revision.stamp()
    }

    /// Advances on every change inside an open frame and on its rollback; never on a settled change.
    pub fn speculative_revision(&self) -> RevisionStamp {
        self.speculative.stamp()
    }

    /// Opens a journal frame: changes from here on stay off `revision` until the root frame commits.
    pub fn open_frame(&mut self) {
        self.frames.push(false);
    }

    /// A nested commit hands its changes to the parent frame; the root commit advances `revision` once.
    pub fn commit_frame(&mut self) {
        if self.frames.pop() != Some(true) {
            return;
        }
        match self.frames.last_mut() {
            Some(parent) => *parent = true,
            None => {
                self.revision.bump();
            }
        }
    }

    /// Drops the frame after its undos ran; `revision` stays exactly where the frame found it.
    pub fn abort_frame(&mut self) {
        if self.frames.pop() == Some(true) {
            self.speculative.bump();
        }
    }

    fn touched(&mut self) {
        match self.frames.last_mut() {
            Some(frame) => {
                *frame = true;
                self.speculative.bump();
            }
            None => {
                self.revision.bump();
            }
        }
    }

    pub fn has_pending_changes(&self) -> bool {
        self.pending_overflowed || !self.pending.is_empty()
    }

    /// Hands every pending change to `each` and empties the log; `true` means it overflowed and every occupant counts as changed.
    pub fn drain_changes(&mut self, mut each: impl FnMut(RidingChange<O>)) -> bool {
        for change in self.pending.drain(..) {
            each(change);
        }
        std::mem::take(&mut self.pending_overflowed)
    }

    /// Drains the pending changes into `feed` as `Riding` changes; an overflowed log invalidates every derivation.
    pub fn drain_changes_into(&mut self, feed: &mut TurnChanges)
    where
        O: OccupantKey,
    {
        let overflowed = self.drain_changes(|change| {
            match change.occupant.as_server_occupant() {
                Some(at) => feed.record_occupant(
                    at,
                    ChangeDomain::Riding,
                    ChangeDomain::Riding,
                    change.reason,
                ),
                None => feed.record_domain(ChangeDomain::Riding, change.reason),
            };
        });
        if overflowed {
            feed.invalidate_all(ChangeReason::Discontinuity);
        }
    }

    fn note(&mut self, occupant: O, reason: ChangeReason) {
        if self.pending_overflowed {
            return;
        }
        let change = RidingChange { occupant, reason };
        if self.pending.last() == Some(&change) {
            return;
        }
        if self.pending.len() >= MAX_PENDING_RIDE_CHANGES {
            self.overflow_pending();
            return;
        }
        self.pending.push(change);
    }

    fn overflow_pending(&mut self) {
        self.pending_overflowed = true;
        self.pending.clear();
    }

    /// The rider and every rider below it, the vehicle with each of its seats, and the vehicle's chain up to its root.
    fn note_edge(&mut self, rider: O, vehicle: O, reason: ChangeReason) {
        self.note_subtree(rider, reason);
        self.note(vehicle, reason);
        let mut seat = 0;
        while let Some(&passenger) = self.down_of(vehicle).get(seat) {
            self.note(passenger, reason);
            seat += 1;
        }
        let mut cur = vehicle;
        for _ in 0..MAX_RIDE_DEPTH {
            let Some(parent) = self.up_of(cur) else {
                return;
            };
            self.note(parent, reason);
            cur = parent;
        }
        self.overflow_pending();
    }

    fn note_subtree(&mut self, top: O, reason: ChangeReason) {
        self.note(top, reason);
        let mut next = self.first_passenger(top);
        let mut steps = 0;
        while let Some(o) = next {
            if steps >= MAX_PENDING_RIDE_CHANGES {
                self.overflow_pending();
                return;
            }
            self.note(o, reason);
            next = self.next_preorder(top, o);
            steps += 1;
        }
    }

    /// A latch change: the vehicle and the first passenger that would control it.
    fn note_control(&mut self, vehicle: O) {
        self.note(vehicle, ChangeReason::RideControl);
        if let Some(first) = self.first_passenger(vehicle) {
            self.note(first, ChangeReason::RideControl);
        }
    }
}

impl<O: RideAddress> RidingView<O> for RidingGraph<O> {
    fn vehicle(&self, o: O) -> Option<O> {
        self.up_of(o)
    }

    fn passengers(&self, o: O) -> &[O] {
        self.down_of(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::PlayerKey;
    use crate::lan::player_record::{BodyGuard, PlayerBody};
    use std::num::NonZeroU32;

    struct Open;

    impl RideRules<ServerOccupant> for Open {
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

    fn entity(slot: u32) -> ServerOccupant {
        ServerOccupant::Entity(EntityKey::from_parts(slot, 1))
    }

    fn player(index: u32) -> ServerOccupant {
        ServerOccupant::Player(PlayerBody {
            key: PlayerKey::from_parts(index, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        })
    }

    fn drained(graph: &mut RidingGraph<ServerOccupant>) -> Vec<(ServerOccupant, ChangeReason)> {
        let mut out = Vec::new();
        assert!(!graph.drain_changes(|c| out.push((c.occupant, c.reason))));
        assert!(!graph.has_pending_changes());
        out
    }

    fn has(changes: &[(ServerOccupant, ChangeReason)], o: ServerOccupant, r: ChangeReason) -> bool {
        changes.contains(&(o, r))
    }

    #[test]
    fn a_player_boarding_ahead_records_rider_shifted_seat_root_chain_and_cleared_latch() {
        let mut graph = RidingGraph::new();
        let (root, mid, cargo, rider) = (entity(1), entity(2), entity(3), player(0));
        graph.start_riding(mid, root, false, &Open).unwrap();
        graph.start_riding(cargo, mid, false, &Open).unwrap();
        assert!(graph.latch_jump(mid, 7));
        drained(&mut graph);
        let before = graph.revision();
        let undo = graph.start_riding(rider, mid, false, &Open).unwrap();
        assert_eq!(undo.state, Some(RideState::new(Some(7))));
        assert!(graph.revision() > before);
        let changes = drained(&mut graph);
        for o in [rider, mid, cargo, root] {
            assert!(has(&changes, o, ChangeReason::RideAttach), "{o:?}");
        }
        assert!(has(&changes, mid, ChangeReason::RideControl));
        assert!(has(&changes, rider, ChangeReason::RideControl));
    }

    #[test]
    fn reseating_a_vehicle_marks_its_indirect_riders_and_eject_detaches_them() {
        let mut graph = RidingGraph::new();
        let (boat, horse, rider, other) = (entity(1), entity(2), player(0), entity(9));
        graph.start_riding(rider, horse, false, &Open).unwrap();
        graph.start_riding(other, boat, false, &Open).unwrap();
        drained(&mut graph);
        graph.start_riding(horse, boat, false, &Open).unwrap();
        let attached = drained(&mut graph);
        for o in [horse, rider, boat, other] {
            assert!(has(&attached, o, ChangeReason::RideAttach), "{o:?}");
        }
        let before = graph.revision();
        assert_eq!(graph.eject_passengers(boat).len(), 2);
        assert!(graph.revision() > before);
        let ejected = drained(&mut graph);
        for o in [horse, rider, other, boat] {
            assert!(has(&ejected, o, ChangeReason::RideDetach), "{o:?}");
        }
        assert_eq!(graph.vehicle_of(rider), Some(horse));
    }

    #[test]
    fn undo_and_detach_all_record_both_ends() {
        let mut graph = RidingGraph::new();
        let (vehicle, front, back, top) = (entity(1), player(0), entity(2), entity(3));
        graph.start_riding(back, vehicle, false, &Open).unwrap();
        graph.start_riding(front, vehicle, false, &Open).unwrap();
        graph.start_riding(top, front, false, &Open).unwrap();
        drained(&mut graph);
        let undo = graph.stop_riding(front).unwrap();
        let stopped = drained(&mut graph);
        for o in [front, top, vehicle, back] {
            assert!(has(&stopped, o, ChangeReason::RideDetach), "{o:?}");
        }
        let before = graph.revision();
        graph.undo(undo);
        assert!(graph.revision() > before);
        assert_eq!(graph.seat_of(front), Some(0));
        let restored = drained(&mut graph);
        for o in [front, top, vehicle, back] {
            assert!(has(&restored, o, ChangeReason::RideReseat), "{o:?}");
        }
        let undos = graph.detach_all(front);
        assert_eq!(undos.len(), 2);
        let detached = drained(&mut graph);
        for o in [front, top, vehicle, back] {
            assert!(has(&detached, o, ChangeReason::RideDetach), "{o:?}");
        }
    }

    #[test]
    fn control_latches_advance_only_when_the_state_changes() {
        let mut graph = RidingGraph::new();
        let (horse, rider) = (entity(1), player(0));
        let before = graph.revision();
        assert!(!graph.latch_jump(horse, 5));
        assert_eq!(graph.take_jump(horse), None);
        graph.restore_ride_state(horse, None);
        assert_eq!(graph.revision(), before);
        assert!(!graph.has_pending_changes());
        graph.start_riding(rider, horse, false, &Open).unwrap();
        drained(&mut graph);
        assert!(graph.latch_jump(horse, 5));
        let latched = drained(&mut graph);
        assert!(has(&latched, horse, ChangeReason::RideControl));
        assert!(has(&latched, rider, ChangeReason::RideControl));
        let before = graph.revision();
        assert_eq!(graph.take_jump(horse), Some(5));
        assert!(graph.revision() > before);
        assert!(has(&drained(&mut graph), horse, ChangeReason::RideControl));
        graph.restore_ride_state(horse, Some(RideState::new(Some(5))));
        assert!(has(&drained(&mut graph), rider, ChangeReason::RideControl));
    }

    #[test]
    fn aborted_frames_leave_the_committed_revision_exact_and_commits_advance_it_once() {
        let mut graph = RidingGraph::new();
        let (horse, boat, rider) = (entity(1), entity(2), player(0));
        graph.start_riding(rider, horse, false, &Open).unwrap();
        let committed = graph.revision();
        let speculative = graph.speculative_revision();
        assert_eq!(speculative, RevisionStamp::ZERO);
        graph.open_frame();
        let undo = graph.stop_riding(rider).unwrap();
        assert_eq!(graph.revision(), committed);
        assert!(graph.speculative_revision() > speculative);
        graph.undo(undo);
        graph.abort_frame();
        assert_eq!(graph.revision(), committed);
        assert_eq!(graph.vehicle_of(rider), Some(horse));
        let after_root_abort = graph.speculative_revision();
        assert!(after_root_abort > speculative);
        graph.open_frame();
        graph.open_frame();
        let inner = graph.stop_riding(rider).unwrap();
        graph.undo(inner);
        graph.abort_frame();
        assert_eq!(graph.revision(), committed);
        assert!(graph.speculative_revision() > after_root_abort);
        graph.commit_frame();
        assert_eq!(graph.revision(), committed);
        graph.open_frame();
        graph.open_frame();
        graph.stop_riding(rider).unwrap();
        graph.start_riding(rider, boat, false, &Open).unwrap();
        graph.commit_frame();
        assert_eq!(graph.revision(), committed);
        graph.commit_frame();
        assert_eq!(
            graph.revision(),
            RevisionStamp::new(committed.epoch, committed.rev + 1)
        );
        assert_eq!(graph.vehicle_of(rider), Some(boat));
    }

    #[test]
    fn drain_into_a_feed_records_occupants_and_an_overflow_invalidates_it() {
        let mut graph = RidingGraph::new();
        let (horse, rider) = (entity(1), player(0));
        graph.start_riding(rider, horse, false, &Open).unwrap();
        let mut feed = TurnChanges::new(None);
        feed.ack_consumer(crate::turn_changes::ConsumerId::Seen);
        graph.drain_changes_into(&mut feed);
        assert!(feed.changes().dirty_occupants().contains(&rider));
        assert!(feed.changes().dirty_occupants().contains(&horse));
        assert_eq!(feed.discontinuity_count(), 0);
        for _ in 0..MAX_PENDING_RIDE_CHANGES {
            graph.latch_jump(horse, 1);
            graph.take_jump(horse);
        }
        assert!(graph.has_pending_changes());
        graph.drain_changes_into(&mut feed);
        assert_eq!(feed.discontinuity_count(), 1);
        assert!(feed.consumer_needs_rebuild(crate::turn_changes::ConsumerId::Seen));
        assert!(!graph.has_pending_changes());
    }
}
