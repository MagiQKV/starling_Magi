//! Vehicles and passengers through an `EntityRef`: what an entity rides, who rides it,
//! getting off, and who holds its lead. Basic topology reads also answer from the client's
//! packet state; riding writes and the remaining reads are server-only.
use super::{
    actors::ActorRef,
    boarding::PlayerVehicleRidePolicy,
    commands::Target,
    mounts_common::steering_item,
    ride_transitions::{RideCause, ServerRidePolicy, VanillaRidePolicy, occupant_kind},
};
use core::ops::ControlFlow;
use mod_api::{
    EntityReadError, EntityRef, Incarnation, LeashHolder, LivingRef, StartRidingRefusal,
};
use sunrise_gameplay_common::game::commands_common::target_id;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_sim::{
    lan::{PlayerBodies as _, player_record::PlayerBody, playerdata::ints_uuid},
    mobs::{Mob, Species, equine, happy_ghast, leash::Holder, nautilus},
    store::{
        base::EntityBase, family::Family, occupant::ServerOccupant, riding::RideRefusal,
        riding_authority::can_serialize_vehicle_kind,
    },
};

pub(in crate::game) fn visit_passenger_tree(
    root: u32,
    mut next_rider: impl FnMut(u32, Option<u32>) -> Option<u32>,
    parent: impl Fn(u32) -> Option<u32>,
    mut visit: impl FnMut(u32) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut vehicle = root;
    let mut after = None;
    loop {
        if let Some(rider) = next_rider(vehicle, after) {
            if rider == root {
                after = Some(rider);
                continue;
            }
            visit(rider)?;
            vehicle = rider;
            after = None;
        } else if vehicle != root
            && let Some(parent) = parent(vehicle)
        {
            after = Some(vehicle);
            vehicle = parent;
        } else {
            return ControlFlow::Continue(());
        }
    }
}

/// The refusal a rejected store ride edit is named by; the checks that tell more run before it.
const fn named_refusal(refusal: RideRefusal) -> StartRidingRefusal {
    match refusal {
        RideRefusal::SelfRide => StartRidingRefusal::SameEntity,
        RideRefusal::Cycle => StartRidingRefusal::Cycle,
        RideRefusal::AlreadyRiding => StartRidingRefusal::AlreadyRiding,
        RideRefusal::DifferentLevel => StartRidingRefusal::NoEntity,
        RideRefusal::Disallowed => StartRidingRefusal::UnsupportedVehicle,
        RideRefusal::Vetoed => StartRidingRefusal::Canceled,
    }
}

impl crate::game::ServerGame<'_> {
    /// The store key of the non-player entity that wire id `id` names now.
    pub(in crate::game) fn riding_wire_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        self.level_occupant(lp, id)?.entity_key()
    }

    /// The exact handle of the live occupant `o` of this turn's level.
    pub(in crate::game) fn riding_entity_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: ServerOccupant,
    ) -> Option<EntityRef> {
        match o {
            ServerOccupant::Entity(key) => {
                if crate::game::ordered_tick::entity_removed(lp, key) {
                    return None;
                }
                let base = lp.common.lv.store.base(key)?;
                Some(EntityRef::new(
                    self.native_lifecycle.epoch()?,
                    base.id,
                    Incarnation::ENTITY,
                ))
            }
            ServerOccupant::Player(body) => {
                Some(self.server_player_body_ref(lp, body.key)?.entity())
            }
        }
    }

    /// The exact handle of whatever holds wire id `id` in this turn's level now.
    pub(in crate::game) fn riding_wire_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityRef> {
        self.riding_entity_ref(lp, self.level_occupant(lp, id)?)
    }

    /// The occupant a command target names now: the acting player, a guest's body, or an entity by wire id.
    fn riding_target_occupant(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<ServerOccupant> {
        match t {
            Target::Player => Some(ServerOccupant::Player(self.server_acting_body(lp)?)),
            Target::Guest(conn) => {
                let key = self.command_guest(conn)?.player;
                self.server
                    .players
                    .current_player_body(key)
                    .map(ServerOccupant::Player)
            }
            other => self.level_occupant(lp, target_id(other)?),
        }
    }

    /// The exact actor a command target names now.
    fn riding_target_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<ActorRef> {
        match self.riding_target_occupant(lp, t)? {
            ServerOccupant::Player(body) => Some(ActorRef::Player(body)),
            ServerOccupant::Entity(key) => Some(ActorRef::Entity(lp.common.lv.store.base(key)?.id)),
        }
    }

    /// The command target of a player body: the acting player, or a guest by connection.
    fn riding_player_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<Target> {
        if self.server_acting_body(lp) == Some(body) {
            return Some(Target::Player);
        }
        Some(Target::Guest(self.server.players.identity(body.key)?.conn))
    }

    fn riding_family(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: ServerOccupant,
    ) -> Option<Family> {
        let base = lp.common.lv.store.base(o.entity_key()?)?;
        store_family(base.kind)
    }

    fn riding_live(&self, lp: &crate::game::server_side::ServerTurn, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Entity(key) => !crate::game::ordered_tick::entity_removed(lp, key),
            ServerOccupant::Player(_) => true,
        }
    }

    /// The handle's target and the occupant it names, both live in this turn's level.
    fn riding_handle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<(Target, ServerOccupant)> {
        let target = self.native_entity_target(lp, entity)?;
        Some((target, self.riding_target_occupant(lp, target)?))
    }

    #[allow(dead_code)]
    fn riding_vehicle_wire(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<u32> {
        let rider = self.riding_target_occupant(lp, t)?;
        let vehicle = lp.common.lv.store.riding().vehicle_of(rider)?;
        self.occupant_wire(lp, vehicle)
    }

    /// The dismount search with a vehicle or passenger lent out of `lv.bodies.mobs`.
    pub(in crate::game::server_side) fn scoped_mob_dismount_location(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: Option<(&Mob, &EntityBase)>,
        vehicle_id: u32,
        rider: Option<sunrise_sim::mobs::MobRead<'_>>,
        passenger: EntityRef,
    ) -> Option<[f64; 3]> {
        let at = if let Some(rider) = rider {
            let rider_yaw = lp
                .common
                .lv
                .store
                .base(self.riding_wire_key(lp, passenger.id().get())?)?
                .yaw;
            if let Some(key) = self
                .riding_wire_key(lp, vehicle_id)
                .filter(|&key| lp.common.lv.bodies.boats.contains(key))
            {
                Some(self.boat_dismount_target(lp, key, f64::from(rider.mob.width()), rider_yaw))
            } else if let Some((mount, mount_base)) = vehicle {
                Some(
                    self.horse_dismount_mobs(lp, (mount, mount_base), (rider.mob, rider.synced))
                        .unwrap_or_else(|| super::mounts::on_top(mount, mount_base)),
                )
            } else {
                self.cart_dismount_mob(lp, vehicle_id, rider.mob)
            }
        } else if let Some((mount, mount_base)) = vehicle {
            match self.native_entity_target(lp, passenger)? {
                Target::Player => Some(self.player_dismount_from_lent_mob(
                    lp,
                    mount,
                    mount_base,
                    lp.common.pl.yaw,
                    lp.common.pl.player.as_ref()?,
                )),
                Target::Guest(conn) => {
                    let guest = self.command_guest_read(lp, conn)?;
                    Some(self.player_dismount_from_lent_mob(
                        lp,
                        mount,
                        mount_base,
                        guest.body.yaw,
                        guest.body.body.motion()?,
                    ))
                }
                _ => None,
            }
        } else {
            let vehicle = self.riding_wire_ref(lp, vehicle_id)?;
            return self.entity_dismount_location(lp, vehicle, LivingRef::new(passenger));
        };
        if let Some(at) = at {
            return Some([at.x, at.y, at.z]);
        }
        let vehicle = self.riding_wire_ref(lp, vehicle_id)?;
        let [x, _, z] = self.entity_position(lp, vehicle)?;
        let [_, [_, top, _]] = self.entity_bounding_box(lp, vehicle)?;
        Some([x, top, z])
    }

    /// A live portal root carries a direct or indirect mount through the riding graph.
    pub(in crate::game::server_side) fn vehicle_tree_contains_mount(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        root: u32,
        mount: u32,
    ) -> bool {
        let (Some(root), Some(mount)) = (
            self.level_occupant(lp, root),
            self.level_occupant(lp, mount),
        ) else {
            return false;
        };
        lp.common.lv.store.riding().root_of(mount) == root
    }

    /// Whether the player `t` holds the stick that steers `species` in either hand.
    pub(in crate::game::server_side) fn native_player_steers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        species: Species,
        t: Target,
    ) -> bool {
        let (main, offhand) = match t {
            Target::Player => (self.common.held(&lp.common), lp.common.pl.offhand.as_ref()),
            Target::Guest(conn) => {
                let Some(guest) = self.command_guest(conn) else {
                    return false;
                };
                let Some(record) = self.server.players.get(guest.player) else {
                    return false;
                };
                let items = record.view();
                (items.main_hand(), items.items.offhand.as_ref())
            }
            _ => return false,
        };
        steering_item(
            species,
            main.map(|s| s.item.as_ref()),
            offhand.map(|s| s.item.as_ref()),
        )
    }
    /// The overrides of `getControllingPassenger` on `mob`: whether the player `rider`, its
    /// first passenger, steers it.
    pub(in crate::game::server_side) fn native_player_controls(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: &Mob,
        rider: Target,
    ) -> bool {
        let species = mob.species();
        match species {
            Species::Pig | Species::Strider => {
                mob.extra.saddled() && self.native_player_steers(lp, species, rider)
            }
            Species::HappyGhast => {
                happy_ghast::wearing_harness(mob) && !happy_ghast::on_still_timeout(mob)
            }
            s if equine::is_equine(s) || nautilus::is_nautilus(s) => mob.extra.saddled(),
            _ => false,
        }
    }
    /// The first passenger, when it steers the entity (`Entity.getControllingPassenger`): a
    /// player in a boat, a player on a mount that is ready for one, or a mob on a mob with AI
    /// unless `#non_controlling_rider` names it. `None` when nothing steers it, or for a stale
    /// handle.
    pub(in crate::game) fn entity_controlling_passenger(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<LivingRef> {
        let (_, vehicle) = self.riding_handle(lp, entity)?;
        let driver = self.with_ride_facts(lp, |facts, graph| {
            facts.controlling_occupant(graph, vehicle)
        })?;
        Some(LivingRef::new(self.riding_entity_ref(lp, driver)?))
    }
    /// Whether both entities share a root vehicle (`Entity.isPassengerOfSameVehicle`): true for
    /// an entity and itself, false for two entities riding nothing. `None` for a stale handle.
    pub(in crate::game) fn entity_is_passenger_of_same_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        other: EntityRef,
    ) -> Option<bool> {
        let (_, entity) = self.riding_handle(lp, entity)?;
        let (_, other) = self.riding_handle(lp, other)?;
        let riding = lp.common.lv.store.riding();
        Some(riding.root_of(entity) == riding.root_of(other))
    }
    /// Where getting off this vehicle puts `passenger` as it stands now, riding it or not. This
    /// is the game's own placement, from the code `stop_riding` runs, so it can differ from
    /// `Entity.getDismountLocationForPassenger`. A player leaves a boat ahead of them or on top
    /// of it, a cart beside or on top of it, a strider by vanilla's search, a happy ghast on
    /// top, and any other mob beside or on top of it. A mob leaves a boat as a player does, a
    /// cart by vanilla's search, a horse, camel or llama at its side or feet, and any other mob
    /// on top: vanilla's searches for `Animal` and the strider don't reach mobs yet, and those
    /// for horses, `Animal` and the cart don't reach players. Nothing rides anything else, so
    /// there it is the top of the box. Reads only: no `mob_ride` or dismount veto is asked and
    /// the passenger's pose stays. `None` for a stale handle, a passenger other than a player
    /// or a mob, a player with no motion state, or a vehicle whose box Sunrise does not keep.
    pub(in crate::game) fn entity_dismount_location(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: EntityRef,
        passenger: LivingRef,
    ) -> Option<[f64; 3]> {
        self.native_entity_target(lp, vehicle)?;
        let id = vehicle.id().get();
        let at = match self.native_entity_target(lp, passenger.entity())? {
            Target::Mob(rider) => self.mob_dismount_point(lp, id, rider),
            Target::Player => {
                self.player_dismount_point(lp, id, lp.common.pl.yaw, lp.common.pl.player.as_ref()?)
            }
            Target::Guest(conn) => {
                let guest = self.command_guest_read(lp, conn)?;
                self.player_dismount_point(lp, id, guest.body.yaw, guest.body.body.motion()?)
            }
            _ => return None,
        };
        if let Some(at) = at {
            return Some([at.x, at.y, at.z]);
        }
        let [x, _, z] = self.entity_position(lp, vehicle)?;
        let [_, [_, top, _]] = self.entity_bounding_box(lp, vehicle)?;
        Some([x, top, z])
    }
    /// A lead's live holder as a handle: `None` when it is out of reach.
    pub(in crate::game::server_side) fn native_leash_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        holder: Option<Holder>,
        player: Option<[i32; 4]>,
    ) -> Option<LeashHolder> {
        Some(match holder {
            None => LeashHolder::Unleashed,
            Some(Holder::Knot(pos)) => LeashHolder::Knot(pos),
            Some(Holder::Mob(id)) => {
                let entity = self.riding_wire_ref(lp, id)?;
                if !matches!(self.native_entity_target(lp, entity), Some(Target::Mob(_))) {
                    return None;
                }
                LeashHolder::Entity(entity)
            }
            Some(Holder::Boat(id)) => {
                let entity = self.riding_wire_ref(lp, id)?;
                if !matches!(self.native_entity_target(lp, entity), Some(Target::Boat(_))) {
                    return None;
                }
                LeashHolder::Entity(entity)
            }
            Some(Holder::Player) => {
                let holder = lp.common.lv.store.by_uuid(ints_uuid(player?))?;
                LeashHolder::Entity(self.riding_entity_ref(lp, holder)?)
            }
        })
    }
    /// The live holder of a mob's or boat's lead (`Leashable.getLeashHolder`), or `Unleashed`
    /// when no lead exists. `None` means an entity that takes no lead, or that the entity,
    /// holder or saved holder is unavailable, stale or in a parked level. Does not load a level.
    pub(in crate::game) fn entity_leash_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<LeashHolder> {
        let target = self.native_entity_target(lp, entity)?;
        let key = self.riding_target_occupant(lp, target)?.entity_key()?;
        match target {
            Target::Mob(_) => {
                let mob = lp.common.lv.bodies.mobs.get(key)?;
                if mob.extra.leash_pending.is_some() {
                    return None;
                }
                self.native_leash_holder(lp, mob.extra.leash, mob.extra.leash_player)
            }
            Target::Boat(_) => {
                let boat = lp.common.lv.bodies.boats.get(key)?;
                if boat.leash_pending.is_some() {
                    return None;
                }
                self.native_leash_holder(lp, boat.leash, self.boat_leash_player(boat))
            }
            _ => None,
        }
    }
    /// Gives the holder the mob's or boat's lead (`Leashable.setLeashedTo`): the entity lets go
    /// of any other holder and gets off its vehicle, where a mod's `mob_ride` lets it. As
    /// there, neither `canBeLeashed` nor the distance is asked: a holder too far away snaps
    /// the lead on the next tick. False for a stale handle, the entity itself, a holder other
    /// than a player, mob or boat, or an entity that takes no lead.
    pub(in crate::game) fn entity_leash_to(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        holder: EntityRef,
    ) -> bool {
        let (Some(target), Some(by)) = (
            self.native_entity_target(lp, entity),
            self.native_entity_target(lp, holder),
        ) else {
            return false;
        };
        if entity == holder {
            return false;
        }
        let (holder, player) = match by {
            Target::Mob(id) => (Holder::Mob(id), None),
            Target::Boat(id) => (Holder::Boat(id), None),
            Target::Player | Target::Guest(_) => match self.native_player_facts(lp, by) {
                Some(facts) => (Holder::Player, Some(facts.uuid)),
                None => return false,
            },
            _ => return false,
        };
        self.native_set_leash(lp, entity, target, holder, player)
    }
    /// Ties the mob's or boat's lead to the fence at `pos`, as `entity_leash_to` does to
    /// an entity; the knot is there while a lead hangs on it. False for a stale handle, an
    /// entity that takes no lead, or no fence at `pos`.
    pub(in crate::game) fn entity_leash_to_knot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pos: [i32; 3],
    ) -> bool {
        let Some(target) = self.native_entity_target(lp, entity) else {
            return false;
        };
        let block = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]));
        if !self.named_block_in_tag("minecraft:fences", &block.name) {
            return false;
        }
        self.native_set_leash(lp, entity, target, Holder::Knot(pos), None)
    }
    /// `Leashable.setLeashedTo` from a handle: the lead first, then off the vehicle.
    pub(in crate::game::server_side) fn native_set_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        target: Target,
        holder: Holder,
        player: Option<[i32; 4]>,
    ) -> bool {
        let leashed = self.set_leash(lp, target, holder, player);
        if leashed {
            self.entity_stop_riding(lp, entity);
        }
        leashed
    }
    /// Takes the lead off a mob or boat: the lead falls as an item with `drop_lead`
    /// (`Leashable.dropLeash`), and is gone without it (`removeLeash`). A mob's removal is heard
    /// by `entity_unleash`. False when no holder has the lead, for a stale handle, or for an
    /// entity that takes no lead. A holder still unresolved from a save is left alone.
    pub(in crate::game) fn entity_detach_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        drop_lead: bool,
    ) -> bool {
        self.native_entity_target(lp, entity)
            .is_some_and(|target| self.detach_leash(lp, target, drop_lead))
    }
    /// Attempts one mount, shared by handle writes and the ride command.
    pub fn start_riding_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
        force: bool,
    ) -> bool {
        self.try_start_riding_target(lp, rider, vehicle, force)
            .is_ok()
    }

    /// `start_riding_target` with its refusal named (`StartRidingRefusal`).
    pub fn try_start_riding_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
        force: bool,
    ) -> Result<(), StartRidingRefusal> {
        self.start_riding_cause(lp, rider, vehicle, force, false, RideCause::Command)
    }

    /// `try_start_riding_target`, where `onto_player` admits a player vehicle for a mob rider:
    /// only `entity_ride_player` passes true, so every other call keeps refusing one, as
    /// vanilla's `startRiding` callers and `/ride` do.
    pub(in crate::game::server_side) fn try_start_riding_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
        force: bool,
        onto_player: bool,
    ) -> Result<(), StartRidingRefusal> {
        self.start_riding_cause(lp, rider, vehicle, force, onto_player, RideCause::Mod)
    }

    /// One mount through the store's riding transition: the named checks first, then the veto, the edit and what the rider's own side does once seated.
    fn start_riding_cause(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
        force: bool,
        onto_player: bool,
        cause: RideCause,
    ) -> Result<(), StartRidingRefusal> {
        if let Target::Guest(conn) = rider {
            if self
                .command_guest(conn)
                .is_none_or(|guest| guest.dimension != lp.common.lv.dim().id())
            {
                return Err(StartRidingRefusal::NoEntity);
            }
            return self
                .for_player(lp, rider, |game, lp| {
                    game.start_riding_cause(lp, Target::Player, vehicle, force, onto_player, cause)
                })
                .unwrap_or(Err(StartRidingRefusal::NoEntity));
        }
        self.native_riding_preconditions(lp, rider, vehicle, force, onto_player)?;
        let (Some(rider_actor), Some(vehicle_actor)) = (
            self.riding_target_actor(lp, rider),
            self.riding_target_actor(lp, vehicle),
        ) else {
            return Err(StartRidingRefusal::NoEntity);
        };
        let policy: &'static dyn ServerRidePolicy = if onto_player {
            &PlayerVehicleRidePolicy
        } else {
            &VanillaRidePolicy
        };
        self.start_riding_actor_with(lp, rider_actor, vehicle_actor, force, cause, policy)
            .map_err(named_refusal)?;
        self.seated_rider(lp, rider, vehicle);
        Ok(())
    }

    /// What the rider's own side does once the store seats it: a player's view and advancement, a mob's place on its seat and its lead.
    fn seated_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
    ) {
        let Some(vehicle_id) = self
            .riding_target_occupant(lp, vehicle)
            .and_then(|at| self.occupant_wire(lp, at))
        else {
            return;
        };
        match rider {
            Target::Player => {
                if let Target::Mob(id) = vehicle {
                    if let Some(mob) = self
                        .riding_wire_key(lp, id)
                        .and_then(|key| lp.common.lv.bodies.mobs.get_mut(key))
                    {
                        mob.extra.flag = false;
                        mob.extra.counter = 0;
                    }
                    lp.common.pl.mount.jump_ticks = 0;
                    lp.common.pl.mount.jump_scale = 0.0;
                }
                self.trigger_player(lp, "minecraft:started_riding");
                self.mounted_player(lp, vehicle_id);
            }
            Target::Mob(id) => {
                self.seat_mob(lp, id);
                self.break_leash(lp, id, true, false);
            }
            _ => {}
        }
    }

    /// Validate rider and vehicle before store checks, naming the first failure in legacy order.
    fn native_riding_preconditions(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        rider: Target,
        vehicle: Target,
        force: bool,
        onto_player: bool,
    ) -> Result<(), StartRidingRefusal> {
        use StartRidingRefusal as R;
        match vehicle {
            Target::Mob(_)
            | Target::Boat(_)
            | Target::Cart(_)
            | Target::Stand(_)
            | Target::General(_)
            | Target::Other(_) => {}
            // Only `ride_player` seats a mob on a player; the plain call refuses one.
            Target::Player | Target::Guest(_) if onto_player && matches!(rider, Target::Mob(_)) => {
            }
            // `Entity.startRiding` refuses an unsaved vehicle type, the player's, before `force`.
            Target::Player | Target::Guest(_) => return Err(R::PlayerVehicle),
            _ => return Err(R::UnsupportedVehicle),
        }
        let (Some(vehicle_at), Some(rider_at)) = (
            self.riding_target_occupant(lp, vehicle),
            self.riding_target_occupant(lp, rider),
        ) else {
            return Err(R::NoEntity);
        };
        let dead_mob_vehicle = matches!(vehicle, Target::Mob(_))
            && vehicle_at
                .entity_key()
                .and_then(|key| {
                    sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                })
                .is_none_or(|mob| !mob.synced.alive());
        if !self.riding_live(lp, vehicle_at)
            || !self.riding_live(lp, rider_at)
            || self.target_removed(lp, &vehicle)
            || self.target_removed(lp, &rider)
            || dead_mob_vehicle
        {
            return Err(R::NoEntity);
        }
        if !matches!(rider, Target::Player | Target::Mob(_) | Target::General(_)) {
            return Err(R::UnsupportedRider);
        }
        if rider_at == vehicle_at {
            return Err(R::SameEntity);
        }
        let riding = lp.common.lv.store.riding();
        if riding.vehicle_of(rider_at) == Some(vehicle_at) {
            return Err(R::AlreadyRiding);
        }
        let kind = occupant_kind(&lp.common.lv.store.view(), vehicle_at).ok_or(R::NoEntity)?;
        if matches!(vehicle, Target::General(_)) && !can_serialize_vehicle_kind(kind) {
            return Err(R::UnsupportedVehicle);
        }
        if riding.has_indirect_passenger(rider_at, vehicle_at) {
            return Err(R::Cycle);
        }
        if !force {
            let cannot_ride = match rider {
                Target::Player => self.server_acting_sneak(lp),
                Target::Mob(_) => rider_at
                    .entity_key()
                    .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                    .is_none_or(|mob| {
                        mob.extra.boarding_cooldown > 0
                            || matches!(mob.species(), Species::Warden | Species::Wither)
                    }),
                Target::General(_) => rider_at
                    .entity_key()
                    .and_then(|key| lp.common.lv.bodies.general.get(key))
                    .is_some_and(|row| row.boarding_cooldown > 0),
                _ => false,
            };
            if cannot_ride {
                return Err(R::CannotRide);
            }
        }
        if matches!(
            vehicle,
            Target::Stand(_) | Target::Other(_) | Target::General(_)
        ) && !VanillaRidePolicy.accepts_passengers(kind)
        {
            return Err(R::UnsupportedVehicle);
        }
        // A boat keeps its storage limit even for a forced mount.
        let storage_limited = matches!(self.riding_family(lp, vehicle_at), Some(Family::Boat));
        if riding.seat_count(vehicle_at) >= VanillaRidePolicy.max_passengers(kind)
            && (!force || storage_limited)
        {
            return Err(R::Full);
        }
        Ok(())
    }

    /// Attempts to board a vehicle through the shared server mount path.
    ///
    /// General rows use the same admission and cancellable mount notifications
    /// as players and mobs. Only the explicit `entity_ride_player` route lets a
    /// mob ride a player; force does not make unsaved vehicles eligible.
    pub fn entity_start_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        vehicle: EntityRef,
        force: bool,
    ) -> Result<(), StartRidingRefusal> {
        let rider = self
            .native_entity_target(lp, entity)
            .ok_or(StartRidingRefusal::NoEntity)?;
        let vehicle = self
            .native_entity_target(lp, vehicle)
            .ok_or(StartRidingRefusal::NoEntity)?;
        self.start_riding_cause(lp, rider, vehicle, force, false, RideCause::Mod)
    }

    /// Gets the entity off its vehicle (`Entity.stopRiding`), where the
    /// vehicle lets it out, as `/ride ... dismount` does. False when it rode
    /// nothing, a mod's `mob_ride` hook kept it on, or for a stale handle.
    pub fn entity_stop_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> bool {
        let Some((t, rider)) = self.riding_handle(lp, entity) else {
            return false;
        };
        let Some(vehicle) = lp.common.lv.store.riding().vehicle_of(rider) else {
            return false;
        };
        match t {
            Target::Mob(id) => self.dismount_mob(lp, id),
            Target::Player | Target::Guest(_) => {
                self.for_player(lp, t, |g, lp| g.stop_riding(lp));
            }
            Target::General(id) => {
                let Some(vehicle) = self.occupant_wire(lp, vehicle) else {
                    return false;
                };
                self.dismount_general(lp, id, vehicle);
            }
            _ => return false,
        }
        lp.common.lv.store.riding().vehicle_of(rider).is_none()
    }
    pub(in crate::game::server_side) fn dismount_general(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        vehicle: u32,
    ) {
        let (Some(rider), Some(vehicle_at)) =
            (self.level_actor(lp, id), self.level_occupant(lp, vehicle))
        else {
            return;
        };
        let Some(rider_at) = self.level_occupant(lp, id) else {
            return;
        };
        if lp.common.lv.store.riding().vehicle_of(rider_at) == Some(vehicle_at) {
            let _ = self.stop_riding_actor(lp, rider, false);
        }
    }

    /// `Entity.setRemoved`: stop each direct passenger in list order, not
    /// the reverse order of `ejectPassengers`. A callback can move a later
    /// passenger, so check each edge again before asking it to stop riding.
    pub(in crate::game::server_side) fn dismount_removed_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        y: f64,
    ) {
        let Some(vehicle_at) = self.level_occupant(lp, vehicle) else {
            return;
        };
        let passengers = lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(vehicle_at)
            .to_vec();
        for rider in passengers {
            if lp.common.lv.store.riding().vehicle_of(rider) != Some(vehicle_at) {
                continue;
            }
            match rider {
                ServerOccupant::Player(body) => {
                    if let Some(target) = self.riding_player_target(lp, body) {
                        self.for_player(lp, target, |g, lp| {
                            g.stop_riding_from_removed_vehicle(lp, vehicle, y)
                        });
                    }
                }
                ServerOccupant::Entity(_) => {
                    let Some(id) = self.occupant_wire(lp, rider) else {
                        continue;
                    };
                    match self.riding_family(lp, rider) {
                        Some(Family::Mob) => self.dismount_mob_from_removed_vehicle(lp, id, y),
                        Some(Family::General) => self.dismount_general(lp, id, vehicle),
                        _ => {}
                    }
                }
            }
        }
    }

    pub(in crate::game::server_side) fn dismount_general_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) {
        let Some(vehicle_at) = self.level_occupant(lp, vehicle) else {
            return;
        };
        let riders: Vec<u32> = lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(vehicle_at)
            .iter()
            .rev()
            .filter(|&&rider| self.riding_family(lp, rider) == Some(Family::General))
            .filter_map(|&rider| self.occupant_wire(lp, rider))
            .collect();
        for rider in riders {
            self.dismount_general(lp, rider, vehicle);
        }
    }

    /// Gets every passenger off the entity (`Entity.ejectPassengers`), last
    /// first as vanilla walks the list, so `mob_ride` hears them in its
    /// order. False when nothing rode it, or for a stale handle.
    pub fn entity_eject_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> bool {
        // Dismount hooks may change the live seat list, so take the initial handles first.
        let mut passengers = Vec::new();
        if self
            .entity_visit_passengers(lp, entity, &mut |rider| {
                passengers.push(rider);
                ControlFlow::Continue(())
            })
            .is_err()
        {
            return false;
        }
        let mut any = false;
        for p in passengers.into_iter().rev() {
            any |= self.entity_stop_riding(lp, p);
        }
        any
    }
}

impl crate::game::ServerGame<'_> {
    /// What the entity rides (`Entity.getVehicle`).
    pub fn entity_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let (_, rider) = self.riding_handle(lp, entity)?;
        let vehicle = lp.common.lv.store.riding().vehicle_of(rider)?;
        self.riding_entity_ref(lp, vehicle)
    }

    /// Whether the entity rides another object.
    pub fn entity_is_passenger(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let (_, rider) = self.riding_handle(lp, entity)?;
        Some(lp.common.lv.store.riding().is_passenger(rider))
    }

    /// Whether the HUD draws this entity's hearts while the local player rides it
    /// (`Entity.showVehicleHealth`, which is `instanceof LivingEntity`).
    pub fn entity_shows_vehicle_health(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(self.native_entity_target(lp, entity)?.is_living())
    }

    /// The lowest vehicle under the entity (`Entity.getRootVehicle`): the
    /// entity itself when it rides nothing.
    pub(in crate::game) fn entity_root_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let (_, rider) = self.riding_handle(lp, entity)?;
        self.riding_entity_ref(lp, lp.common.lv.store.riding().root_of(rider))
    }

    /// `Entity.getPassengers`: handles in boarding order.
    pub fn entity_visit_passengers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let target = self.native_server_entity_target(lp, entity)?;
        let vehicle = self
            .riding_target_occupant(lp, target)
            .ok_or(EntityReadError::Stale)?;
        for &rider in lp.common.lv.store.riding().passengers_of(vehicle) {
            if let Some(rider) = self.riding_entity_ref(lp, rider)
                && visit(rider).is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Whether any object rides the entity.
    pub fn entity_is_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let (_, vehicle) = self.riding_handle(lp, entity)?;
        Some(lp.common.lv.store.riding().has_passengers(vehicle))
    }

    /// `Entity.getIndirectPassengers`: every rider below the entity, each before its own passengers.
    pub(in crate::game) fn entity_visit_indirect_passengers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        let target = self.native_server_entity_target(lp, entity)?;
        let root = self
            .riding_target_occupant(lp, target)
            .ok_or(EntityReadError::Stale)?;
        for rider in lp.common.lv.store.riding().all_passengers_preorder(root) {
            if let Some(rider) = self.riding_entity_ref(lp, rider)
                && visit(rider).is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// The wire id of the lowest vehicle under `target`: its own when it rides nothing.
    pub(in crate::game) fn native_root_vehicle_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) -> Option<u32> {
        let rider = self.riding_target_occupant(lp, target)?;
        self.occupant_wire(lp, lp.common.lv.store.riding().root_of(rider))
    }

    /// The number of objects that could themselves have a mount, bounding a
    /// walk of valid links.
    pub(in crate::game) fn riding_link_limit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> usize {
        lp.common.lv.store.live_count()
            + self
                .server
                .lan
                .as_ref()
                .map_or(0, |host| host.hub.guests.len())
            + 1
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

#[cfg(test)]
pub mod tests {
    use super::super::{
        actors::ActorRef,
        boats_common::Boat,
        commands::Target,
        minecarts::{CartKind, Minecart},
        native_entity_refs::tests::fixture_resident_column,
    };
    use crate::game::ServerGame;
    use mod_api::{
        self, EntityId, EntityMountEvent, EntityReadError, EntityRef, EntityUnleashEvent, Flow,
        Hooks, LivingRef, ServerHost, StartRidingRefusal,
    };
    use std::{
        ops::ControlFlow,
        sync::{Arc, Mutex},
    };
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::{
        SideGame as _,
        native_entity_refs_common::{
            NativeEntityRefsCommonGameExt1 as _, NativeEntityRefsCommonGameExt5 as _,
        },
    };
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::{
        mobs::Mob,
        store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
        },
    };

    fn collect_entity_visit<E>(
        visit: impl FnOnce(&mut dyn FnMut(EntityRef) -> ControlFlow<()>) -> Result<ControlFlow<()>, E>,
    ) -> Result<Vec<EntityRef>, E> {
        let mut entities = Vec::new();
        let _ = visit(&mut |entity| {
            entities.push(entity);
            ControlFlow::Continue(())
        })?;
        Ok(entities)
    }

    pub(in crate::game) struct MountObserver(pub(in crate::game) Arc<Mutex<Vec<bool>>>);
    #[mod_api::__subscriptions]
    impl Hooks for MountObserver {
        fn entity_mount(&self, _: &mut dyn ServerHost, event: &mut EntityMountEvent<'_>) -> Flow {
            self.0.lock().unwrap().push(event.mounting);
            if event.mounting {
                Flow::Continue
            } else {
                Flow::Cancel
            }
        }
    }

    #[derive(Debug, PartialEq)]
    pub(in crate::game) struct SeatMountPayload {
        pub(in crate::game) entity: u32,
        pub(in crate::game) kind: String,
        pub(in crate::game) vehicle: u32,
        pub(in crate::game) vehicle_kind: String,
        pub(in crate::game) mounting: bool,
    }

    pub(in crate::game) struct SeatMountObserver {
        pub(in crate::game) events: Arc<Mutex<Vec<SeatMountPayload>>>,
        pub(in crate::game) cancel: Arc<std::sync::atomic::AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for SeatMountObserver {
        fn entity_mount(&self, _: &mut dyn ServerHost, event: &mut EntityMountEvent<'_>) -> Flow {
            self.events.lock().unwrap().push(SeatMountPayload {
                entity: event.entity,
                kind: event.kind.into(),
                vehicle: event.vehicle,
                vehicle_kind: event.vehicle_kind.into(),
                mounting: event.mounting,
            });
            if self.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    fn admit_parts(id: u32, kind: &str, at: Vec3, yaw: f32) -> (EntityBase, ColdBase) {
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let mut base = EntityBase::new(
            EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        (base, ColdBase::new())
    }

    fn add_mob_facing(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        name: &str,
        at: Vec3,
        yaw: f32,
    ) -> EntityRef {
        let kind = game.res.mob_types().get(name).unwrap().clone();
        let (base, cold) = admit_parts(id, name, at, yaw);
        game.admit_new_mob(lp, base, cold, Mob::new(kind, yaw));
        game.riding_wire_ref(lp, id).unwrap()
    }

    fn add_mob(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        name: &str,
        at: Vec3,
    ) -> EntityRef {
        add_mob_facing(game, lp, id, name, at, 0.0)
    }

    fn add_boat(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        wood: &str,
        at: Vec3,
        yaw: f32,
    ) -> EntityRef {
        let (base, cold) = admit_parts(id, &format!("minecraft:{wood}_boat"), at, yaw);
        game.admit_new_boat(lp, base, cold, Boat::new(wood.into(), at, yaw));
        game.riding_wire_ref(lp, id).unwrap()
    }

    fn add_cart(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: Vec3,
    ) -> EntityRef {
        let (base, cold) = admit_parts(id, "minecraft:minecart", at, 0.0);
        game.admit_new_cart(lp, base, cold, Minecart::new(CartKind::Rideable, at));
        game.riding_wire_ref(lp, id).unwrap()
    }

    fn add_stand(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: Vec3,
    ) -> EntityRef {
        let (base, cold) = admit_parts(id, "minecraft:armor_stand", at, 0.0);
        let stand = sunrise_sim::entities::ArmorStand::new(at, 0.0);
        game.admit_new_armor_stand(lp, base, cold, stand);
        game.riding_wire_ref(lp, id).unwrap()
    }

    fn add_other(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        at: Vec3,
    ) -> EntityRef {
        let (base, cold) = admit_parts(id, kind, at, 0.0);
        let other = super::super::commands::OtherEntity {
            size_answer: None,
            attachment_lifetime: Default::default(),
            knot_check: None,
            interaction: None,
            id,
            kind: kind.into(),
            position: at,
            yaw: 0.0,
            pitch: 0.0,
        };
        let bounds =
            sunrise_core::geometry::Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
        let body = sunrise_sim::store::entity_store::FamilyBody::for_kind(base.kind);
        crate::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            |bodies, key| {
                bodies.others.insert(key, other);
            },
        )
        .unwrap();
        game.riding_wire_ref(lp, id).unwrap()
    }

    fn mob_mut<'a>(
        game: &ServerGame<'_>,
        lp: &'a mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> &'a mut Mob {
        let key = game.riding_wire_key(lp, id).unwrap();
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    fn vehicle_wire(
        game: &ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        rider: u32,
    ) -> Option<u32> {
        let rider = game.level_occupant(lp, rider)?;
        let vehicle = lp.common.lv.store.riding().vehicle_of(rider)?;
        game.occupant_wire(lp, vehicle)
    }

    fn no_items(lp: &crate::game::server_side::ServerTurn) -> bool {
        lp.common.lv.bodies.items.iter().len() == 0
    }

    fn force_off(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) {
        game.stop_riding_actor(lp, ActorRef::Entity(entity.id()), true)
            .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn generic_seat_mount_payloads_cancellation_and_capacity() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let events = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "seat_mount_observer",
            Box::new(SeatMountObserver {
                events: events.clone(),
                cancel: cancel.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    game.options.dedicated = Some(Vec::new());
                    for (index, vehicle_kind) in [
                        "minecraft:armor_stand",
                        "minecraft:block_display",
                        "minecraft:item_display",
                        "minecraft:text_display",
                        "minecraft:marker",
                        "minecraft:interaction",
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let id = 200 + index as u32 * 3;
                        let vehicle = if vehicle_kind == "minecraft:armor_stand" {
                            add_stand(game, lp, id, Vec3::ZERO)
                        } else {
                            add_other(game, lp, id, vehicle_kind, Vec3::ZERO)
                        };
                        let rider = add_mob(game, lp, id + 1, "minecraft:zombie", Vec3::ZERO);
                        let second = add_mob(game, lp, id + 2, "minecraft:skeleton", Vec3::ZERO);
                        let payload = |entity, kind: &str, mounting| SeatMountPayload {
                            entity,
                            kind: kind.into(),
                            vehicle: id,
                            vehicle_kind: vehicle_kind.into(),
                            mounting,
                        };
                        events.lock().unwrap().clear();
                        if vehicle_kind == "minecraft:marker" {
                            // Marker.couldAcceptPassenger refuses even a forced mount, before any hook.
                            assert!(game.entity_start_riding(lp, rider, vehicle, false).is_err());
                            assert!(game.entity_start_riding(lp, rider, vehicle, true).is_err());
                            assert_eq!(rider.vehicle(&game.at_ref(lp)), None);
                            assert_eq!(
                                collect_entity_visit(
                                    |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                                ),
                                Ok(vec![])
                            );
                            assert!(events.lock().unwrap().is_empty());
                            continue;
                        }

                        // A canceled handle write reports the type but changes neither side.
                        cancel.store(true, Ordering::SeqCst);
                        assert!(game.entity_start_riding(lp, rider, vehicle, false).is_err());
                        assert_eq!(rider.vehicle(&game.at_ref(lp)), None);
                        assert_eq!(
                            collect_entity_visit(
                                |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                            ),
                            Ok(vec![])
                        );
                        assert_eq!(
                            *events.lock().unwrap(),
                            [payload(id + 1, "minecraft:zombie", true)]
                        );

                        cancel.store(false, Ordering::SeqCst);
                        assert!(game.entity_start_riding(lp, rider, vehicle, false).is_ok());
                        assert_eq!(rider.vehicle(&game.at_ref(lp)), Some(vehicle));
                        // Default Entity.canAddPassenger requires an empty seat. No hook for refusal.
                        assert!(
                            game.entity_start_riding(lp, second, vehicle, false)
                                .is_err()
                        );
                        assert_eq!(second.vehicle(&game.at_ref(lp)), None);
                        assert_eq!(
                            collect_entity_visit(
                                |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                            ),
                            Ok(vec![rider])
                        );
                        assert_eq!(events.lock().unwrap().len(), 2);
                        // /ride uses the same forced path, which permits more generic passengers.
                        assert!(game.entity_start_riding(lp, second, vehicle, true).is_ok());
                        assert_eq!(second.vehicle(&game.at_ref(lp)), Some(vehicle));
                        assert_eq!(
                            collect_entity_visit(
                                |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                            ),
                            Ok(vec![rider, second])
                        );

                        cancel.store(true, Ordering::SeqCst);
                        assert!(!game.entity_stop_riding(lp, rider));
                        assert_eq!(rider.vehicle(&game.at_ref(lp)), Some(vehicle));
                        assert_eq!(
                            collect_entity_visit(
                                |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                            ),
                            Ok(vec![rider, second])
                        );
                        cancel.store(false, Ordering::SeqCst);
                        assert!(game.entity_stop_riding(lp, rider));
                        assert!(game.entity_stop_riding(lp, second));
                        assert_eq!(rider.vehicle(&game.at_ref(lp)), None);
                        assert_eq!(second.vehicle(&game.at_ref(lp)), None);
                        assert_eq!(
                            collect_entity_visit(
                                |visit| vehicle.visit_passengers(&game.at_ref(lp), visit)
                            ),
                            Ok(vec![])
                        );
                        assert_eq!(
                            *events.lock().unwrap(),
                            [
                                payload(id + 1, "minecraft:zombie", true),
                                payload(id + 1, "minecraft:zombie", true),
                                payload(id + 2, "minecraft:skeleton", true),
                                payload(id + 1, "minecraft:zombie", false),
                                payload(id + 1, "minecraft:zombie", false),
                                payload(id + 2, "minecraft:skeleton", false),
                            ]
                        );
                    }
                })
            });
        });
    }

    pub(in crate::game) struct UnleashObserver(pub(in crate::game) Arc<Mutex<u32>>);
    #[mod_api::__subscriptions]
    impl Hooks for UnleashObserver {
        fn entity_unleash(&self, _: &mut dyn ServerHost, _: &mut EntityUnleashEvent<'_>) {
            *self.0.lock().unwrap() += 1;
        }
    }

    #[test]
    #[ignore = "daily"]
    fn canceled_dismount_keeps_old_mount_and_mount_hook_fires_once() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mount_observer",
            Box::new(MountObserver(events.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    for id in [40, 41, 42] {
                        add_mob(game, lp, id, "minecraft:pig", Vec3::ZERO);
                    }
                    assert!(game.start_riding_target(lp, Target::Mob(40), Target::Mob(41), true));
                    assert!(!game.start_riding_target(lp, Target::Mob(40), Target::Mob(42), true));
                    assert_eq!(vehicle_wire(game, lp, 40), Some(41));
                    assert_eq!(*events.lock().unwrap(), [true, true, false]);
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn full_vehicle_checks_distinguish_forced_mobs_from_storage_limits() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mount_observer",
            Box::new(MountObserver(events.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    game.ui.registries.permission = 4;
                    let zombie = add_mob(game, lp, 40, "minecraft:zombie", Vec3::ZERO);
                    add_mob(game, lp, 41, "minecraft:pig", Vec3::ZERO);
                    add_mob(game, lp, 42, "minecraft:sheep", Vec3::ZERO);
                    add_mob(game, lp, 43, "minecraft:cow", Vec3::ZERO);
                    add_boat(game, lp, 44, "oak", Vec3::ZERO, 0.0);
                    let pig =
                        "ride @e[type=minecraft:zombie,limit=1] mount @e[type=minecraft:pig,limit=1]";
                    let boat = "ride @e[type=minecraft:zombie,limit=1] mount @e[type=minecraft:oak_boat,limit=1]";
                    assert!(game.run_command(lp, pig));
                    force_off(game, lp, zombie);
                    assert!(game.run_command(lp, boat));
                    force_off(game, lp, zombie);
                    assert!(game.start_riding_target(lp, Target::Mob(42), Target::Mob(41), true));
                    assert!(game.start_riding_target(lp, Target::Mob(43), Target::Boat(44), true));
                    add_riding_guest(game, lp);
                    give_riding_body(game, lp, 1);
                    assert!(game.start_riding_target(
                        lp,
                        Target::Guest(1),
                        Target::Boat(44),
                        true
                    ));
                    events.lock().unwrap().clear();
                    for id in [41, 44] {
                        let vehicle = game.riding_wire_ref(lp, id).unwrap();
                        assert_eq!(
                            game.entity_start_riding(lp, zombie, vehicle, false),
                            Err(StartRidingRefusal::Full),
                            "vehicle {id} is full"
                        );
                    }
                    // Boats keep their storage limit even for commands and forced handles.
                    assert!(!game.run_command(lp, boat));
                    let vehicle = game.riding_wire_ref(lp, 44).unwrap();
                    assert_eq!(
                        game.entity_start_riding(lp, zombie, vehicle, true),
                        Err(StartRidingRefusal::Full)
                    );
                    assert!(events.lock().unwrap().is_empty());
                    // /ride forces mob boarding: capacity alone must not suppress its hook.
                    assert!(game.run_command(lp, pig));
                    assert_eq!(*events.lock().unwrap(), [true]);
                    assert_eq!(vehicle_wire(game, lp, 40), Some(41));
                    assert_eq!(vehicle_wire(game, lp, 42), Some(41));
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn camel_admits_multiple_mob_passengers_but_not_a_fourth() {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for (id, name) in [
                    (70, "minecraft:camel"),
                    (71, "minecraft:camel_husk"),
                    (72, "minecraft:happy_ghast"),
                ] {
                    add_mob(game, lp, id, name, Vec3::ZERO);
                }
                for id in 73..=76 {
                    add_mob(game, lp, id, "minecraft:pig", Vec3::ZERO);
                }
                // Capacity counts real player bodies.
                let player = add_riding_guest(game, lp);
                give_riding_body(game, lp, 1);
                let player_id = guest_entity(game, lp, player).id().get();
                assert!(game.start_riding_target(lp, Target::Guest(1), Target::Mob(70), true));
                assert!(game.start_riding_target(lp, Target::Mob(73), Target::Mob(70), false));
                assert!(game.start_riding_target(lp, Target::Mob(74), Target::Mob(70), false));
                assert!(!game.start_riding_target(lp, Target::Mob(75), Target::Mob(70), false));
                assert_eq!(game.passenger_order(lp, 70), [player_id, 73, 74]);
                // Force bypasses mob capacity, without losing any existing passenger.
                assert!(game.start_riding_target(lp, Target::Mob(75), Target::Mob(70), true));
                assert_eq!(game.passenger_order(lp, 70), [player_id, 73, 74, 75]);
                game.dismount_mob(lp, 73);
                game.dismount_mob(lp, 74);
                game.dismount_mob(lp, 75);
                let guest = guest_entity(game, lp, player);
                assert!(game.entity_stop_riding(lp, guest));
                for vehicle in [70, 71, 72] {
                    let capacity = if vehicle == 72 { 4 } else { 3 };
                    // Fresh riders isolate canAddPassenger from the 60-tick boarding cooldown.
                    let first = 100 + vehicle * 10;
                    for id in first..=first + capacity {
                        add_mob(game, lp, id, "minecraft:pig", Vec3::ZERO);
                    }
                    for rider in first..first + capacity {
                        assert!(
                            game.start_riding_target(
                                lp,
                                Target::Mob(rider),
                                Target::Mob(vehicle),
                                false
                            ),
                            "ordinary passenger {rider} must fit vehicle {vehicle}"
                        );
                    }
                    assert!(
                        !game.start_riding_target(
                            lp,
                            Target::Mob(first + capacity),
                            Target::Mob(vehicle),
                            false
                        ),
                        "a fresh passenger must not fit beyond vehicle {vehicle}'s capacity"
                    );
                    for rider in first..first + capacity {
                        game.dismount_mob(lp, rider);
                    }
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn boat_and_cart_interactions_use_shared_mount_path() {
        use super::super::InteractTarget;
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
                game.with_console_body(lp, console_body, |game, lp| {
                    lp.common.pl.yaw = 10.0;
                    add_boat(game, lp, 60, "oak", Vec3::ZERO, 45.0);
                    assert!(game.interact_boat(
                        lp,
                        Some(InteractTarget {
                            id: 60,
                            location: [0.0; 3]
                        })
                    ));
                    assert!(game.acting_rides(lp, 60));
                    assert_eq!(lp.common.pl.yaw, 10.0, "mounting keeps the rider's view");
                    assert!(game.leave_acting(lp));
                    add_cart(game, lp, 61, Vec3::ZERO);
                    assert!(game.interact_cart(
                        lp,
                        Some(InteractTarget {
                            id: 61,
                            location: [0.0; 3]
                        })
                    ));
                    assert!(game.acting_rides(lp, 61));
                })
            })
        });
    }

    /// `Entity.showVehicleHealth` is `instanceof LivingEntity`: a horse shows its hearts, a
    /// boat does not.
    #[test]
    #[ignore = "daily"]
    fn a_living_vehicle_shows_its_health_and_a_boat_does_not() {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let horse = add_mob(game, lp, 70, "minecraft:horse", Vec3::ZERO);
                let boat = add_boat(game, lp, 71, "oak", Vec3::ZERO, 0.0);
                let host = game.at_ref(lp);
                assert_eq!(horse.shows_vehicle_health(&host), Some(true));
                assert_eq!(boat.shows_vehicle_health(&host), Some(false));
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn handles_reject_held_out_and_stale_entities() {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let rider = add_mob(game, lp, 50, "minecraft:pig", Vec3::ZERO);
                let vehicle = add_mob(game, lp, 51, "minecraft:pig", Vec3::ZERO);
                assert!(
                    game.entity_start_riding(lp, stale(rider), vehicle, true)
                        .is_err()
                );
                game.server.held_out.push(51);
                assert!(game.entity_start_riding(lp, rider, vehicle, true).is_err());
                game.server.held_out.pop();
                assert!(game.entity_start_riding(lp, rider, vehicle, true).is_ok());
                assert_eq!(vehicle_wire(game, lp, 50), Some(51));
            })
        });
    }

    fn new_riding_guest(
        conn: u32,
        uuid: u128,
        entity_id: Option<i32>,
    ) -> sunrise_sim::lan::guest::Guest {
        use std::sync::{atomic::AtomicI32, mpsc};
        use sunrise_protocol::packets::configuration::ClientInformation;
        use sunrise_sim::lan::{Joined, PlayerSender, guest::Guest};

        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            Joined {
                conn,
                uuid,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            20,
            [0.0; 3],
            8,
        );
        guest.placed = true;
        if let Some(entity_id) = entity_id {
            guest.entity_id = entity_id;
        }
        guest
    }

    /// Opens a fixture LAN host with no guests.
    fn open_riding_host(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
        use sunrise_sim::lan::{NetConfig, hub::HubConfig};

        let settings = super::super::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "EntityRidingTest".into(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(lp, settings, net, config).unwrap();
    }

    /// Adds one placed guest to the open fixture host and returns its record handle.
    fn add_guest(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        uuid: u128,
        entity_id: Option<i32>,
    ) -> mod_api::PlayerRef {
        let mut guest = new_riding_guest(conn, uuid, entity_id);
        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: guest.is_fake(),
                name: guest.name.as_str().into(),
            },
        )
        .unwrap();
        let key = guest.player;
        let lan = game.server.lan.as_mut().unwrap();
        lan.hub.guests.push(guest, &mut game.server.players);
        game.server_player_ref(lp, key).unwrap()
    }

    /// Opens a fixture LAN host with one placed guest (UUID 123, conn 1).
    fn add_riding_guest(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> mod_api::PlayerRef {
        open_riding_host(game, lp);
        add_guest(game, lp, 1, 123, None)
    }

    /// Gives guest `conn` a motion state at the origin so its body can ride.
    fn give_riding_body(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let motion = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
        crate::game::native_guest_turn_tests::give_admitted_guest_body(
            game, lp, conn, motion, false,
        );
    }

    /// The exact entity handle of the player's current body.
    fn guest_entity(
        game: &ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        player: mod_api::PlayerRef,
    ) -> EntityRef {
        game.server_player_body(lp, player).unwrap().entity()
    }

    pub(in crate::game::server_side) fn stale(entity: EntityRef) -> EntityRef {
        EntityRef::new(
            mod_api::WorldEpoch::new(entity.epoch().get().wrapping_add(1)),
            entity.id(),
            entity.incarnation(),
        )
    }
    /// A floor of stone at y 63 around the origin, with air above it.
    pub(in crate::game::server_side) fn lay_floor(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -4..=4 {
            for z in -4..=4 {
                lp.common.lv.world.set(x, 63, z, stone).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_nested_tree_lists_passengers_depth_first_and_shares_its_root() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let camel = add_mob(game, lp, 80, "minecraft:camel", Vec3::ZERO);
                let first = add_mob(game, lp, 81, "minecraft:pig", Vec3::ZERO);
                let second = add_mob(game, lp, 82, "minecraft:pig", Vec3::ZERO);
                let top = add_mob(game, lp, 83, "minecraft:zombie", Vec3::ZERO);
                let apart = add_mob(game, lp, 84, "minecraft:cow", Vec3::ZERO);
                for (rider, vehicle) in [(81, 80), (82, 80), (83, 81)] {
                    assert!(game.start_riding_target(
                        lp,
                        Target::Mob(rider),
                        Target::Mob(vehicle),
                        true
                    ));
                }
                assert_eq!(
                    collect_entity_visit(|visit| camel.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![first, second])
                );
                assert_eq!(
                    collect_entity_visit(
                        |visit| camel.visit_indirect_passengers(&game.at_ref(lp), visit)
                    ),
                    Ok(vec![first, top, second])
                );
                assert_eq!(
                    collect_entity_visit(
                        |visit| first.visit_indirect_passengers(&game.at_ref(lp), visit)
                    ),
                    Ok(vec![top])
                );
                assert_eq!(
                    top.visit_indirect_passengers(&game.at_ref(lp), &mut |_| panic!(
                        "empty tree visited"
                    )),
                    Ok(ControlFlow::Continue(()))
                );

                assert_eq!(
                    top.is_passenger_of_same_vehicle(&game.at_ref(lp), second),
                    Some(true)
                );
                assert_eq!(
                    top.is_passenger_of_same_vehicle(&game.at_ref(lp), camel),
                    Some(true)
                );
                assert_eq!(
                    top.is_passenger_of_same_vehicle(&game.at_ref(lp), apart),
                    Some(false)
                );
                assert_eq!(
                    apart.is_passenger_of_same_vehicle(&game.at_ref(lp), apart),
                    Some(true)
                );
                assert_eq!(
                    top.is_passenger_of_same_vehicle(&game.at_ref(lp), stale(camel)),
                    None
                );
                assert_eq!(
                    stale(camel).visit_indirect_passengers(&game.at_ref(lp), &mut |_| panic!(
                        "stale tree visited"
                    )),
                    Err(EntityReadError::Stale)
                );
                assert_eq!(stale(camel).controlling_passenger(&game.at_ref(lp)), None);
                // Dying is not removal: a dead first passenger still owns its place.
                let first_key = game.riding_wire_key(lp, 81).unwrap();
                game.with_mob_synced(lp, first_key, |w| w.set_health(0.0));
                assert_eq!(
                    collect_entity_visit(|visit| camel.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![first, second])
                );
                assert_eq!(
                    camel
                        .controlling_passenger(&game.at_ref(lp))
                        .map(|r| r.entity()),
                    Some(first)
                );
                game.with_mob_synced(lp, first_key, |w| w.set_health(1.0));
                assert_eq!(top.vehicle(&game.at_ref(lp)), Some(first));
                assert_eq!(top.is_passenger(&game.at_ref(lp)), Some(true));
                assert_eq!(top.root_vehicle(&game.at_ref(lp)), Some(camel));
                assert_eq!(apart.root_vehicle(&game.at_ref(lp)), Some(apart));
                let mut visited = None;
                assert_eq!(
                    camel.visit_indirect_passengers(&game.at_ref(lp), &mut |rider| {
                        assert!(visited.replace(rider).is_none());
                        ControlFlow::Break(())
                    }),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(visited, Some(first));
                assert_eq!(stale(top).root_vehicle(&game.at_ref(lp)), None);
                assert_eq!(stale(top).is_passenger(&game.at_ref(lp)), None);
                assert_eq!(stale(top).is_vehicle(&game.at_ref(lp)), None);
                // The topology walk must not truncate a valid tree at an arbitrary depth.
                let root = add_mob(game, lp, 200, "minecraft:pig", Vec3::ZERO);
                let mut leaf = root;
                for id in 201..=270 {
                    let rider = add_mob(game, lp, id, "minecraft:pig", Vec3::ZERO);
                    assert!(game.start_riding_target(
                        lp,
                        Target::Mob(id),
                        Target::Mob(leaf.id().get()),
                        true
                    ));
                    leaf = rider;
                }
                assert_eq!(leaf.root_vehicle(&game.at_ref(lp)), Some(root));
                // A cycle cannot be seated.
                assert_eq!(
                    game.try_start_riding_target(
                        lp,
                        Target::Mob(200),
                        Target::Mob(leaf.id().get()),
                        true
                    ),
                    Err(StartRidingRefusal::Cycle)
                );
                assert_eq!(leaf.root_vehicle(&game.at_ref(lp)), Some(root));
                assert_eq!(
                    collect_entity_visit(
                        |visit| root.visit_indirect_passengers(&game.at_ref(lp), visit)
                    )
                    .unwrap()
                    .into_iter()
                    .map(|rider| rider.id().get())
                    .collect::<Vec<_>>(),
                    (201..=270).collect::<Vec<_>>()
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn passengers_keep_the_order_they_boarded_in_not_the_mob_list() {
        use sunrise_core::nbt::Tag;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let camel = add_mob(game, lp, 80, "minecraft:camel", Vec3::ZERO);
                let first = add_mob(game, lp, 81, "minecraft:pig", Vec3::ZERO);
                let second = add_mob(game, lp, 82, "minecraft:pig", Vec3::ZERO);
                let top = add_mob(game, lp, 83, "minecraft:zombie", Vec3::ZERO);
                for (rider, vehicle) in [(82, 80), (81, 80), (83, 81)] {
                    assert!(game.start_riding_target(
                        lp,
                        Target::Mob(rider),
                        Target::Mob(vehicle),
                        true
                    ));
                }
                assert_eq!(
                    collect_entity_visit(|visit| camel.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![second, first])
                );
                assert_eq!(
                    collect_entity_visit(
                        |visit| camel.visit_indirect_passengers(&game.at_ref(lp), visit)
                    ),
                    Ok(vec![second, first, top])
                );

                // The first rider going leaves the next in line first, whatever the mob list says.
                let driver = add_mob(game, lp, 85, "minecraft:zombie", Vec3::ZERO);
                let vehicle = add_mob(game, lp, 86, "minecraft:camel", Vec3::ZERO);
                let next = add_mob(game, lp, 87, "minecraft:skeleton", Vec3::ZERO);
                let last = add_mob(game, lp, 88, "minecraft:husk", Vec3::ZERO);
                for rider in [last, next, driver] {
                    assert!(game.entity_start_riding(lp, rider, vehicle, true).is_ok());
                }
                assert_eq!(
                    collect_entity_visit(|visit| vehicle.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![last, next, driver])
                );
                // `Entity.saveWithoutId` writes `getPassengers`, so a reload keeps the order.
                let key = game.riding_wire_key(lp, 86).unwrap();
                let saved = game.mob_tree_nbt(lp, key);
                let Some(Tag::List(riders)) = saved.get("Passengers") else {
                    panic!("no Passengers in {saved:?}");
                };
                let kinds: Vec<_> = riders.iter().map(|r| r.get("id").cloned()).collect();
                let kind = |name: &str| Some(Tag::String(name.into()));
                assert_eq!(
                    kinds,
                    [
                        kind("minecraft:husk"),
                        kind("minecraft:skeleton"),
                        kind("minecraft:zombie")
                    ]
                );
                assert_eq!(
                    vehicle.controlling_passenger(&game.at_ref(lp)),
                    Some(LivingRef::new(last))
                );
                assert!(game.entity_stop_riding(lp, last));
                assert_eq!(game.passenger_order(lp, 86).first(), Some(&87));
                assert_eq!(
                    vehicle.controlling_passenger(&game.at_ref(lp)),
                    Some(LivingRef::new(next))
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_player_boards_ahead_of_a_mob_and_behind_a_player_as_add_passenger_says() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lay_floor(game, lp);
                let at = Vec3::new(0.5, 64.0, 0.5);
                let first_player = add_riding_guest(game, lp);
                let second_player = add_guest(game, lp, 2, 456, Some(21));
                for conn in [1, 2] {
                    let motion = PlayerMotion::new(game.motion, at);
                    crate::game::native_guest_turn_tests::give_admitted_guest_body(
                        game, lp, conn, motion, false,
                    );
                }
                let one = guest_entity(game, lp, first_player);
                let two = guest_entity(game, lp, second_player);
                let ghast = add_mob(game, lp, 140, "minecraft:happy_ghast", at);
                let cow = add_mob(game, lp, 141, "minecraft:cow", at);
                let pig = add_mob(game, lp, 142, "minecraft:pig", at);

                // Ahead of a mob, behind the mobs once a player is first: `[one, cow, pig, two]`.
                assert!(game.entity_start_riding(lp, cow, ghast, true).is_ok());
                assert!(game.entity_start_riding(lp, one, ghast, true).is_ok());
                assert_eq!(
                    collect_entity_visit(|visit| ghast.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![one, cow])
                );
                assert!(game.entity_start_riding(lp, pig, ghast, true).is_ok());
                assert_eq!(
                    collect_entity_visit(|visit| ghast.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![one, cow, pig])
                );
                // On its own turn too, before the turn's end writes the record back.
                game.as_player(lp, 2, |game, lp| {
                    assert!(game.start_riding_target(lp, Target::Player, Target::Mob(140), true));
                    assert_eq!(
                        collect_entity_visit(
                            |visit| ghast.visit_passengers(&game.at_ref(lp), visit)
                        ),
                        Ok(vec![one, cow, pig, two])
                    );
                })
                .unwrap();
                assert_eq!(
                    collect_entity_visit(|visit| ghast.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![one, cow, pig, two])
                );

                // The first player leaving leaves a mob first, and the next player goes ahead of it.
                assert!(game.entity_stop_riding(lp, one));
                assert_eq!(
                    collect_entity_visit(|visit| ghast.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![cow, pig, two])
                );
                assert!(game.entity_start_riding(lp, one, ghast, true).is_ok());
                assert_eq!(
                    collect_entity_visit(|visit| ghast.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![one, cow, pig, two])
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_first_passenger_controls_only_what_it_can_steer() {
        use sunrise_items::items::ItemStack;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let ravager = add_mob(game, lp, 90, "minecraft:ravager", Vec3::ZERO);
                let zombie = add_mob(game, lp, 91, "minecraft:zombie", Vec3::ZERO);
                assert_eq!(ravager.controlling_passenger(&game.at_ref(lp)), None);
                assert!(game.start_riding_target(lp, Target::Mob(91), Target::Mob(90), true));
                assert_eq!(
                    ravager.controlling_passenger(&game.at_ref(lp)),
                    Some(LivingRef::new(zombie))
                );
                assert!(game.mob_set_no_ai(lp, mod_api::MobRef::new(ravager), true));
                assert_eq!(ravager.controlling_passenger(&game.at_ref(lp)), None);
                assert!(game.mob_set_no_ai(lp, mod_api::MobRef::new(ravager), false));

                // `#non_controlling_rider` keeps a mob from steering.
                let cow = add_mob(game, lp, 92, "minecraft:cow", Vec3::ZERO);
                let slime = add_mob(game, lp, 93, "minecraft:slime", Vec3::ZERO);
                assert!(game.start_riding_target(lp, Target::Mob(93), Target::Mob(92), true));
                assert_eq!(
                    collect_entity_visit(|visit| cow.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![slime])
                );
                assert_eq!(cow.controlling_passenger(&game.at_ref(lp)), None);

                // A player steers a boat at once, a pig only saddled and with the stick in hand.
                let guest = add_riding_guest(game, lp);
                give_riding_body(game, lp, 1);
                let player = guest_entity(game, lp, guest);
                let conn = 1;
                let boat = add_boat(game, lp, 95, "oak", Vec3::ZERO, 0.0);
                // A mob in a boat steers nothing, and a player boarding after it goes first.
                let sailor = add_mob(game, lp, 88, "minecraft:zombie", Vec3::ZERO);
                assert!(game.start_riding_target(lp, Target::Mob(88), Target::Boat(95), true));
                assert_eq!(
                    collect_entity_visit(|visit| boat.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![sailor])
                );
                assert_eq!(boat.controlling_passenger(&game.at_ref(lp)), None);
                let pig = add_mob(game, lp, 96, "minecraft:pig", Vec3::ZERO);
                let ride = |game: &mut crate::game::ServerGame<'_>,
                            lp: &mut crate::game::server_side::ServerTurn,
                            vehicle: Target| {
                    assert!(game.start_riding_target(lp, Target::Guest(conn), vehicle, true));
                };
                ride(game, lp, Target::Boat(95));
                assert_eq!(
                    boat.controlling_passenger(&game.at_ref(lp)),
                    Some(LivingRef::new(player))
                );
                ride(game, lp, Target::Mob(96));
                assert_eq!(
                    collect_entity_visit(|visit| pig.visit_passengers(&game.at_ref(lp), visit)),
                    Ok(vec![player])
                );
                assert_eq!(pig.controlling_passenger(&game.at_ref(lp)), None);
                mob_mut(game, lp, 96).extra.set_saddled(true);
                assert_eq!(pig.controlling_passenger(&game.at_ref(lp)), None);
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, conn)
                    .unwrap()
                    .common
                    .offhand = Some(ItemStack::new("minecraft:carrot_on_a_stick", 1));
                let steered = Some(LivingRef::new(player));
                assert_eq!(pig.controlling_passenger(&game.at_ref(lp)), steered);

                // A horse and nautilus need a saddle, a strider its stick too, a happy ghast a harness.
                let mount = |game: &mut crate::game::ServerGame<'_>,
                             lp: &mut crate::game::server_side::ServerTurn,
                             id,
                             name| {
                    let entity = add_mob(game, lp, id, name, Vec3::ZERO);
                    ride(game, lp, Target::Mob(id));
                    assert_eq!(
                        entity.controlling_passenger(&game.at_ref(lp)),
                        None,
                        "{name}"
                    );
                    entity
                };
                for (id, name) in [(97, "minecraft:horse"), (98, "minecraft:nautilus")] {
                    let entity = mount(game, lp, id, name);
                    mob_mut(game, lp, id).extra.set_saddled(true);
                    assert_eq!(
                        entity.controlling_passenger(&game.at_ref(lp)),
                        steered,
                        "{name}"
                    );
                }
                let strider = mount(game, lp, 99, "minecraft:strider");
                mob_mut(game, lp, 99).extra.set_saddled(true);
                assert_eq!(strider.controlling_passenger(&game.at_ref(lp)), None);
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, conn)
                    .unwrap()
                    .common
                    .offhand = Some(ItemStack::new("minecraft:warped_fungus_on_a_stick", 1));
                assert_eq!(strider.controlling_passenger(&game.at_ref(lp)), steered);
                let ghast = mount(game, lp, 89, "minecraft:happy_ghast");
                mob_mut(game, lp, 89)
                    .extra
                    .set_body(Some("minecraft:white_harness".into()));
                assert_eq!(ghast.controlling_passenger(&game.at_ref(lp)), steered);
                mob_mut(game, lp, 89).extra.counter = 10;
                assert_eq!(ghast.controlling_passenger(&game.at_ref(lp)), None);
                // Both endpoints can be non-mobs: the root walk visits the player's boat.
                ride(game, lp, Target::Boat(95));
                assert_eq!(player.root_vehicle(&game.at_ref(lp)), Some(boat));
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_drops_gates_a_dying_mobs_lead_in_the_tick_not_in_detach() {
        use sunrise_game_data::gamerules::Value;
        use sunrise_sim::{
            mobs::{MobEvent, leash::Holder},
            motion::PlayerMotion,
        };
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let at = Vec3::new(0.5, 64.0, 0.5);
                let cow = add_mob(game, lp, 160, "minecraft:cow", at);
                let holder = add_mob(game, lp, 161, "minecraft:sheep", at);
                let cow_key = game.riding_wire_key(lp, 160).unwrap();
                game.with_mob_synced(lp, cow_key, |w| w.set_health(0.0));
                let tick_cleanup =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        mob_mut(game, lp, 160).extra.leash = Some(Holder::Mob(161));
                        // What `leash::tick` sends for a mob that is not alive.
                        let event = MobEvent::LeashBreak {
                            mob: 160,
                            drop: true,
                            sound: false,
                        };
                        let mut events = vec![event];
                        game.server_handle_mob_events_reusable(lp, &mut events)
                            .unwrap();
                        assert_eq!(mob_mut(game, lp, 160).extra.leash, None);
                    };

                // `tickLeash`: `removeLeash` with the rule off, `dropLeash` with it on.
                game.ui.rules.set("entity_drops", Value::Bool(false));
                tick_cleanup(game, lp);
                assert!(no_items(lp));
                game.ui.rules.set("entity_drops", Value::Bool(true));
                tick_cleanup(game, lp);
                take_one_lead(game, lp, at);

                // `Leashable.dropLeash` asks no rule: the lead falls as promised.
                game.ui.rules.set("entity_drops", Value::Bool(false));
                assert!(cow.leash_to(&mut game.at(lp), holder));
                assert!(cow.detach_leash(&mut game.at(lp), true));
                take_one_lead(game, lp, at);

                // Neither does `Entity.dropAllLeashConnections`, which calls it for a player's mobs.
                let guest = add_riding_guest(game, lp);
                let motion = PlayerMotion::new(game.motion, at);
                crate::game::native_guest_turn_tests::give_admitted_guest_body(
                    game, lp, 1, motion, false,
                );
                let player = guest_entity(game, lp, guest);
                assert!(cow.leash_to(&mut game.at(lp), player));
                let dropped = game.as_player(lp, 1, |game, lp| game.drop_all_leash_connections(lp));
                assert_eq!(dropped, Some(true));
                assert_eq!(mob_mut(game, lp, 160).extra.leash, None);
                take_one_lead(game, lp, at);
            })
        });
    }

    /// Asks where `rider` gets off `vehicle`, on foot and riding, then has it really get off:
    /// all three must agree. Returns the spot.
    pub(in crate::game::server_side) fn get_off(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: EntityRef,
        vehicle: EntityRef,
    ) -> [f64; 3] {
        let living = LivingRef::new(rider);
        let asked = vehicle.dismount_location(&game.at_ref(lp), living).unwrap();
        assert!(game.entity_start_riding(lp, rider, vehicle, true).is_ok());
        assert_eq!(
            vehicle.dismount_location(&game.at_ref(lp), living),
            Some(asked)
        );
        assert!(game.entity_stop_riding(lp, rider));
        assert_eq!(game.entity_position(lp, rider), Some(asked));
        asked
    }
    /// The level holds exactly one dropped item, a single lead at `at`; takes it away.
    fn take_one_lead(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
    ) {
        assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
        let (key, item) = lp.common.lv.bodies.items.iter().next().unwrap();
        assert_eq!(&*item.stack.item, "minecraft:lead");
        assert_eq!(item.stack.count, 1);
        assert_eq!(lp.common.lv.store.base(key).unwrap().position(), at);
        game.remove_item_entity(lp, key);
    }
    pub(in crate::game::server_side) fn assert_near(at: [f64; 3], expected: [f64; 3]) {
        let near = at.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-4);
        assert!(near, "{at:?} is not {expected:?}");
    }

    #[test]
    #[ignore = "daily"]
    fn a_mob_gets_off_where_the_query_says() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lay_floor(game, lp);
                let at = Vec3::new(0.5, 64.0, 0.5);
                let rider = add_mob(game, lp, 100, "minecraft:zombie", at);
                // On top of every mob with no rule of its own, an `Animal` and a strider included.
                for (id, name, height) in [
                    (101, "minecraft:cow", 1.4),
                    (102, "minecraft:strider", 1.7),
                    (103, "minecraft:spider", 0.9),
                    (104, "minecraft:happy_ghast", 4.0),
                ] {
                    let vehicle = add_mob(game, lp, id, name, at);
                    assert_near(get_off(game, lp, rider, vehicle), [0.5, 64.0 + height, 0.5]);
                }
                // At a right-handed rider's right, `(1.3964844 + 0.6 + 1e-5) / 2` from a horse's centre.
                let rider_key = game.riding_wire_key(lp, 100).unwrap();
                game.with_mob_synced(lp, rider_key, |w| w.set_left_handed(false));
                let horse = add_mob(game, lp, 105, "minecraft:horse", at);
                assert_near(get_off(game, lp, rider, horse), [-0.49825, 64.0, 0.5]);
                // Ahead of it past a boat's side, `(1.375 * sqrt 2 + 0.6 + 1e-5) / 2` from its centre.
                let boat = add_boat(game, lp, 106, "oak", at, 0.0);
                assert_near(get_off(game, lp, rider, boat), [0.5, 64.0, 1.77229]);
                // A cart facing south lets it off to the north.
                let cart = add_cart(game, lp, 107, at);
                assert_near(get_off(game, lp, rider, cart), [0.5, 64.0, -0.5]);
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_player_gets_off_where_the_query_says() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lay_floor(game, lp);
                let at = Vec3::new(0.5, 64.0, 0.5);
                let guest = add_riding_guest(game, lp);
                let motion = PlayerMotion::new(game.motion, at);
                crate::game::native_guest_turn_tests::give_admitted_guest_body(
                    game, lp, 1, motion, false,
                );
                let player = guest_entity(game, lp, guest);

                // Animal searches neighbouring block centres, then the other side past a wall.
                let cow = add_mob(game, lp, 120, "minecraft:cow", at);
                assert_near(get_off(game, lp, player, cow), [-0.5, 64.0, 0.5]);
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                for y in [64, 65] {
                    lp.common.lv.world.set(-1, y, 0, stone).unwrap();
                }
                assert_near(get_off(game, lp, player, cow), [1.5, 64.0, 0.5]);
                for y in [64, 65] {
                    lp.common.lv.world.set(-1, y, 0, air).unwrap();
                }

                // A strider's search starts along the player's facing, a block's centre on the floor.
                let strider = add_mob(game, lp, 121, "minecraft:strider", at);
                assert_near(get_off(game, lp, player, strider), [0.5, 64.0, 1.5]);
                let ghast = add_mob(game, lp, 122, "minecraft:happy_ghast", at);
                assert_near(get_off(game, lp, player, ghast), [0.5, 68.0, 0.5]);
                let boat = add_boat(game, lp, 125, "oak", at, 0.0);
                assert_near(get_off(game, lp, player, boat), [0.5, 64.0, 1.77229]);
                // As for a mob, a cart facing south lets it off to the north.
                let cart = add_cart(game, lp, 124, at);
                assert_near(get_off(game, lp, player, cart), [0.5, 64.0, -0.5]);
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_player_gets_off_along_their_own_yaw_on_their_turn_or_not() {
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lay_floor(game, lp);
                let at = Vec3::new(0.5, 64.0, 0.5);
                let guest = add_riding_guest(game, lp);
                let motion = PlayerMotion::new(game.motion, at);
                crate::game::native_guest_turn_tests::give_admitted_guest_body(
                    game, lp, 1, motion, false,
                );
                crate::game::native_guest_turn_tests::with_guest_body(game, 1, |body| {
                    *body.yaw = 45.0
                });
                let player = guest_entity(game, lp, guest);
                // Boarding turns the player to the vehicle, so it faces the same way.
                let boat = add_boat(game, lp, 150, "oak", at, 45.0);
                let boat_key = game.riding_wire_key(lp, 150).unwrap();
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .previous_yaw = 45.0;
                let strider = add_mob_facing(game, lp, 151, "minecraft:strider", at, 45.0);

                // `getCollisionHorizontalEscapeVector` at 45 degrees: `(1.375 * sqrt 2 + 0.6 + 1e-5) / 2` from a boat's centre.
                let past_boat = [-0.77229, 64.0, 1.77229];
                // `(0.9 + 0.6 + 1e-5) / 2` from a strider's: the centre of the block there.
                let past_strider = [-0.5, 64.0, 1.5];
                assert_near(get_off(game, lp, player, boat), past_boat);
                assert_near(get_off(game, lp, player, strider), past_strider);
                game.as_player(lp, 1, |game, lp| {
                    assert_eq!(game.native_entity_target(lp, player), Some(Target::Player));
                    assert_near(get_off(game, lp, player, boat), past_boat);
                    assert_near(get_off(game, lp, player, strider), past_strider);
                })
                .unwrap();
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dismount_location_answers_without_a_ride_or_a_live_handle() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let at = Vec3::new(0.5, 64.0, 0.5);
                let cow = add_mob(game, lp, 130, "minecraft:cow", at);
                let rider = add_mob(game, lp, 131, "minecraft:zombie", at);
                let living = LivingRef::new(rider);
                // Nothing rides a player: the top of its box.
                let guest = add_riding_guest(game, lp);
                give_riding_body(game, lp, 1);
                let player = guest_entity(game, lp, guest);
                let [_, [_, top, _]] = game.entity_bounding_box(lp, player).unwrap();
                let [x, _, z] = game.entity_position(lp, player).unwrap();
                assert_eq!(
                    player.dismount_location(&game.at_ref(lp), living),
                    Some([x, top, z])
                );

                assert_eq!(stale(cow).dismount_location(&game.at_ref(lp), living), None);
                assert_eq!(
                    cow.dismount_location(&game.at_ref(lp), LivingRef::new(stale(rider))),
                    None
                );
                // A player with no motion state has nothing to measure.
                crate::game::native_guest_turn_tests::with_guest_body(game, 1, |parts| {
                    parts.body.take()
                });
                assert_eq!(
                    cow.dismount_location(&game.at_ref(lp), LivingRef::new(player)),
                    None
                );
                // A marker's zero-sized box still answers its position with the box's top as Y.
                let marker = add_other(game, lp, 132, "minecraft:marker", at);
                assert_eq!(
                    marker.dismount_location(&game.at_ref(lp), living),
                    Some([0.5, 64.0, 0.5])
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn leash_writes_change_the_holder_and_tell_the_mods() {
        use mod_api::LeashHolder;
        use sunrise_sim::{mobs::leash::Pending, motion::PlayerMotion};
        let unleashed = Arc::new(Mutex::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "unleash_observer",
            Box::new(UnleashObserver(unleashed.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    lay_floor(game, lp);
                    let registry = game.pack.assets.registry;
                    let fence = registry.default_state("minecraft:oak_fence").unwrap();
                    lp.common.lv.world.set(2, 64, 2, fence).unwrap();
                    let at = Vec3::new(0.5, 64.0, 0.5);
                    let cow = add_mob(game, lp, 110, "minecraft:cow", at);
                    let holder = add_mob(game, lp, 111, "minecraft:sheep", at);
                    let vehicle = add_mob(game, lp, 112, "minecraft:pig", at);
                    let boat = add_boat(game, lp, 113, "oak", at, 0.0);

                    // A mob's lead goes to a mob, and the leashed mob gets off its vehicle.
                    assert!(game.entity_start_riding(lp, cow, vehicle, true).is_ok());
                    assert!(cow.leash_to(&mut game.at(lp), holder));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(holder))
                    );
                    assert_eq!(cow.vehicle(&game.at_ref(lp)), None);

                    // Taking the lead over is no removal; a fence holds it by position.
                    assert!(cow.leash_to(&mut game.at(lp), boat));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(boat))
                    );
                    assert!(cow.leash_to_knot(&mut game.at(lp), [2, 64, 2]));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Knot([2, 64, 2]))
                    );
                    assert_eq!(*unleashed.lock().unwrap(), 0);

                    // Refused: the entity itself, a block that is no fence, a stale side.
                    assert!(!cow.leash_to(&mut game.at(lp), cow));
                    assert!(!cow.leash_to_knot(&mut game.at(lp), [0, 63, 0]));
                    assert!(!cow.leash_to(&mut game.at(lp), stale(holder)));
                    assert!(!stale(cow).leash_to(&mut game.at(lp), holder));
                    assert!(!stale(cow).leash_to_knot(&mut game.at(lp), [2, 64, 2]));
                    assert!(!stale(cow).detach_leash(&mut game.at(lp), true));
                    assert_eq!(stale(cow).leash_holder(&game.at_ref(lp)), None);
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Knot([2, 64, 2]))
                    );

                    // `removeLeash` leaves no item, `dropLeash` drops one; both tell `entity_unleash`.
                    assert!(cow.detach_leash(&mut game.at(lp), false));
                    assert!(no_items(lp));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Unleashed)
                    );
                    assert_eq!(*unleashed.lock().unwrap(), 1);
                    assert!(!cow.detach_leash(&mut game.at(lp), false));
                    assert!(cow.leash_to(&mut game.at(lp), holder));
                    assert!(cow.detach_leash(&mut game.at(lp), true));
                    // At the cow's feet, on top of the pig it was taken off.
                    take_one_lead(game, lp, Vec3::new(0.5, 64.0 + f64::from(0.9_f32), 0.5));
                    assert_eq!(*unleashed.lock().unwrap(), 2);

                    // A boat is leashable too, and a player is not.
                    assert_eq!(
                        boat.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Unleashed)
                    );
                    assert!(boat.leash_to(&mut game.at(lp), holder));
                    assert_eq!(
                        boat.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(holder))
                    );
                    assert!(boat.detach_leash(&mut game.at(lp), false));
                    assert_eq!(
                        boat.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Unleashed)
                    );
                    assert!(no_items(lp));
                    assert!(boat.leash_to(&mut game.at(lp), holder));
                    assert!(boat.detach_leash(&mut game.at(lp), true));
                    assert_eq!(
                        boat.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Unleashed)
                    );
                    take_one_lead(game, lp, at);

                    // A player holds it by UUID, whether in the hub's record or on their own turn.
                    let guest = add_riding_guest(game, lp);
                    let motion = PlayerMotion::new(game.motion, at);
                    crate::game::native_guest_turn_tests::give_admitted_guest_body(
                        game, lp, 1, motion, false,
                    );
                    let player = guest_entity(game, lp, guest);
                    assert!(cow.leash_to(&mut game.at(lp), player));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(player))
                    );
                    assert!(!player.leash_to(&mut game.at(lp), cow));
                    assert_eq!(player.leash_holder(&game.at_ref(lp)), None);
                    assert!(cow.detach_leash(&mut game.at(lp), false));
                    game.as_player(lp, 1, |game, lp| {
                        assert!(cow.leash_to(&mut game.at(lp), player));
                        assert_eq!(
                            cow.leash_holder(&game.at_ref(lp)),
                            Some(LeashHolder::Entity(player))
                        );
                    })
                    .unwrap();
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(player))
                    );
                    assert!(cow.detach_leash(&mut game.at(lp), false));

                    // A holder unresolved from a save reads as unknown; `setLeashedTo` replaces it.
                    mob_mut(game, lp, 110).extra.leash_pending = Some(Pending::Uuid([0, 0, 0, 99]));
                    assert_eq!(cow.leash_holder(&game.at_ref(lp)), None);
                    assert!(!cow.detach_leash(&mut game.at(lp), true));
                    assert!(mob_mut(game, lp, 110).extra.leash_pending.is_some());
                    assert!(cow.leash_to(&mut game.at(lp), holder));
                    assert_eq!(
                        cow.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(holder))
                    );
                    let boat_key = game.riding_wire_key(lp, 113).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .boats
                        .get_mut(boat_key)
                        .unwrap()
                        .leash_pending = Some(Pending::Uuid([0, 0, 0, 99]));
                    assert_eq!(boat.leash_holder(&game.at_ref(lp)), None);
                    assert!(!boat.detach_leash(&mut game.at(lp), true));
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .boats
                            .get(boat_key)
                            .unwrap()
                            .leash_pending
                            .is_some()
                    );
                    assert!(boat.leash_to(&mut game.at(lp), holder));
                    assert_eq!(
                        boat.leash_holder(&game.at_ref(lp)),
                        Some(LeashHolder::Entity(holder))
                    );
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mount_rejects_cycles_and_respects_cooldown_unless_forced() {
        super::super::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                for id in [30, 31, 32] {
                    add_mob(game, lp, id, "minecraft:pig", Vec3::ZERO);
                }
                mob_mut(game, lp, 30).extra.boarding_cooldown = 10;
                assert!(!game.start_riding_target(lp, Target::Mob(30), Target::Mob(31), false));
                assert!(game.start_riding_target(lp, Target::Mob(30), Target::Mob(31), true));
                assert!(!game.start_riding_target(lp, Target::Mob(30), Target::Mob(31), true));
                assert!(!game.start_riding_target(lp, Target::Mob(31), Target::Mob(30), true));
                assert!(!game.start_riding_target(lp, Target::Mob(32), Target::Mob(31), false));
                assert!(game.start_riding_target(lp, Target::Mob(32), Target::Mob(31), true));
                assert_eq!(vehicle_wire(game, lp, 30), Some(31));
                assert_eq!(game.passenger_order(lp, 31).first(), Some(&30));
                assert_eq!(vehicle_wire(game, lp, 32), Some(31));
                game.dismount_mob(lp, 30);
                assert_eq!(vehicle_wire(game, lp, 30), None);
                assert_eq!(mob_mut(game, lp, 30).extra.boarding_cooldown, 60);
                assert!(!game.start_riding_target(lp, Target::Mob(30), Target::Mob(32), false));
                assert!(game.start_riding_target(lp, Target::Mob(30), Target::Mob(32), true));
                assert_eq!(vehicle_wire(game, lp, 30), Some(32));
            })
        });
    }
}
