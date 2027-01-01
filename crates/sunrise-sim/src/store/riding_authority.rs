use super::classes_generated::kind_spec;
use mod_api::__private::entity_types as vt;
use mod_api::EntityTypeKey;

const MAX_CHAIN_DEPTH: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Server,
    Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MoveSim {
    AuthoritativeSide,
    ServerAndClient,
    AuthoritativeSideAndServer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MoveSimRule {
    Fixed(MoveSim),
    IfDeadOrDying { then: MoveSim, otherwise: MoveSim },
}

impl MoveSimRule {
    pub const fn resolve(self, dead_or_dying: bool) -> MoveSim {
        match self {
            Self::Fixed(sim) => sim,
            Self::IfDeadOrDying { then, otherwise } => {
                if dead_or_dying {
                    then
                } else {
                    otherwise
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Membership {
    Ticking,
    Listed,
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyAvailability {
    Endpoint,
    Body,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TickEligibility {
    Root,
    Passenger,
    Skip,
}

pub trait RidingView<O: Copy + Eq> {
    fn vehicle(&self, o: O) -> Option<O>;
    fn passengers(&self, o: O) -> &[O];
}

pub trait ControlFacts<O: Copy + Eq> {
    fn kind(&self, o: O) -> EntityTypeKey;
    fn is_player(&self, o: O) -> bool;
    fn is_local_player(&self, o: O) -> bool;
    fn is_mob(&self, o: O) -> bool;
    fn saddled(&self, o: O) -> bool;
    fn no_ai(&self, o: O) -> bool;

    fn can_control_vehicle(&self, _o: O) -> bool {
        true
    }

    fn holding_carrot_on_a_stick(&self, _o: O) -> bool {
        false
    }

    fn holding_warped_fungus_on_a_stick(&self, _o: O) -> bool {
        false
    }

    fn wearing_body_armor(&self, _o: O) -> bool {
        false
    }

    fn on_still_timeout(&self, _o: O) -> bool {
        false
    }
}

pub trait MoveFacts<O: Copy + Eq>: ControlFacts<O> {
    fn dead_or_dying(&self, o: O) -> bool;

    fn move_sim_rule(&self, o: O) -> MoveSimRule {
        generated_move_sim_rule(self.kind(o))
    }
}

pub fn generated_move_sim_rule(kind: EntityTypeKey) -> MoveSimRule {
    kind_spec(kind).map_or(MoveSimRule::Fixed(MoveSim::AuthoritativeSide), |spec| {
        spec.traits.move_sim
    })
}

pub trait TickFacts<O: Copy + Eq>: MoveFacts<O> {
    fn membership(&self, o: O) -> Membership;
    fn body(&self, o: O) -> BodyAvailability;
    fn removed(&self, o: O) -> bool;
    fn frozen(&self, o: O) -> bool;
}

pub const fn is_boat_kind(kind: EntityTypeKey) -> bool {
    matches!(
        kind,
        vt::ACACIA_BOAT
            | vt::ACACIA_CHEST_BOAT
            | vt::BAMBOO_RAFT
            | vt::BAMBOO_CHEST_RAFT
            | vt::BIRCH_BOAT
            | vt::BIRCH_CHEST_BOAT
            | vt::CHERRY_BOAT
            | vt::CHERRY_CHEST_BOAT
            | vt::DARK_OAK_BOAT
            | vt::DARK_OAK_CHEST_BOAT
            | vt::JUNGLE_BOAT
            | vt::JUNGLE_CHEST_BOAT
            | vt::MANGROVE_BOAT
            | vt::MANGROVE_CHEST_BOAT
            | vt::OAK_BOAT
            | vt::OAK_CHEST_BOAT
            | vt::PALE_OAK_BOAT
            | vt::PALE_OAK_CHEST_BOAT
            | vt::POPLAR_BOAT
            | vt::POPLAR_CHEST_BOAT
            | vt::SPRUCE_BOAT
            | vt::SPRUCE_CHEST_BOAT
    )
}

pub fn root_vehicle<O: Copy + Eq>(g: &dyn RidingView<O>, mut o: O) -> O {
    for _ in 0..MAX_CHAIN_DEPTH {
        let Some(parent) = g.vehicle(o) else {
            break;
        };
        o = parent;
    }
    o
}

fn mob_controlling<O: Copy + Eq>(vehicle: O, first: O, f: &dyn ControlFacts<O>) -> Option<O> {
    (!f.no_ai(vehicle) && f.is_mob(first) && f.can_control_vehicle(first)).then_some(first)
}

pub fn controlling<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    vehicle: O,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    let first = *g.passengers(vehicle).first()?;
    let kind = f.kind(vehicle);
    if is_boat_kind(kind) {
        return f.is_player(first).then_some(first);
    }
    match kind {
        vt::HORSE
        | vt::DONKEY
        | vt::MULE
        | vt::SKELETON_HORSE
        | vt::ZOMBIE_HORSE
        | vt::CAMEL
        | vt::CAMEL_HUSK
        | vt::LLAMA
        | vt::TRADER_LLAMA
        | vt::NAUTILUS
        | vt::ZOMBIE_NAUTILUS => {
            if f.saddled(vehicle) && f.is_player(first) {
                Some(first)
            } else {
                mob_controlling(vehicle, first, f)
            }
        }
        vt::PIG => {
            if f.saddled(vehicle) && f.is_player(first) && f.holding_carrot_on_a_stick(first) {
                Some(first)
            } else {
                mob_controlling(vehicle, first, f)
            }
        }
        vt::STRIDER => {
            if f.saddled(vehicle) && f.is_player(first) && f.holding_warped_fungus_on_a_stick(first)
            {
                Some(first)
            } else {
                mob_controlling(vehicle, first, f)
            }
        }
        vt::HAPPY_GHAST => {
            if f.wearing_body_armor(vehicle) && !f.on_still_timeout(vehicle) && f.is_player(first) {
                Some(first)
            } else {
                mob_controlling(vehicle, first, f)
            }
        }
        _ => {
            if f.is_mob(vehicle) {
                mob_controlling(vehicle, first, f)
            } else {
                None
            }
        }
    }
}

pub fn direct_controlled_vehicle<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    rider: O,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    g.vehicle(rider)
        .filter(|&v| controlling(g, v, f) == Some(rider))
}

pub fn controlled_root<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    rider: O,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    let root = root_vehicle(g, rider);
    (root != rider && controlling(g, root, f) == Some(rider)).then_some(root)
}

pub fn is_client_authoritative<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    f: &dyn ControlFacts<O>,
) -> bool {
    let mut cur = o;
    for _ in 0..MAX_CHAIN_DEPTH {
        if f.is_player(cur) {
            return true;
        }
        let Some(next) = controlling(g, cur, f) else {
            return false;
        };
        cur = next;
    }
    false
}

pub fn is_local_client_authoritative<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    f: &dyn ControlFacts<O>,
) -> bool {
    let mut cur = o;
    for _ in 0..MAX_CHAIN_DEPTH {
        if f.is_player(cur) {
            return f.is_local_player(cur);
        }
        let Some(next) = controlling(g, cur, f) else {
            return false;
        };
        cur = next;
    }
    false
}

pub fn is_local_instance_authoritative<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    side: Side,
    f: &dyn ControlFacts<O>,
) -> bool {
    match side {
        Side::Client => is_local_client_authoritative(g, o, f),
        Side::Server => !is_client_authoritative(g, o, f),
    }
}

pub fn is_effective_ai<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    side: Side,
    f: &dyn ControlFacts<O>,
) -> bool {
    if f.is_player(o) {
        matches!(side, Side::Server) || f.is_local_player(o)
    } else {
        is_local_instance_authoritative(g, o, side, f)
    }
}

pub fn move_sim<O: Copy + Eq>(o: O, f: &dyn MoveFacts<O>) -> MoveSim {
    match f.move_sim_rule(o) {
        MoveSimRule::Fixed(sim) => sim,
        MoveSimRule::IfDeadOrDying { then, otherwise } => {
            if f.dead_or_dying(o) {
                then
            } else {
                otherwise
            }
        }
    }
}

pub fn can_simulate_movement<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    side: Side,
    f: &dyn MoveFacts<O>,
) -> bool {
    match move_sim(o, f) {
        MoveSim::ServerAndClient => true,
        MoveSim::AuthoritativeSide => is_local_instance_authoritative(g, o, side, f),
        MoveSim::AuthoritativeSideAndServer => {
            matches!(side, Side::Server) || is_local_client_authoritative(g, o, f)
        }
    }
}

pub fn client_tick<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    o: O,
    f: &dyn TickFacts<O>,
) -> TickEligibility {
    if f.removed(o) {
        return TickEligibility::Skip;
    }
    if g.vehicle(o).is_some() {
        if f.is_player(o) || f.membership(o) == Membership::Ticking {
            TickEligibility::Passenger
        } else {
            TickEligibility::Skip
        }
    } else if f.membership(o) == Membership::Ticking && !f.frozen(o) {
        TickEligibility::Root
    } else {
        TickEligibility::Skip
    }
}

/// Vanilla `PlayerRideableJumping` kinds whose jump bar the client drives.
pub const fn is_jumpable_mount_kind(kind: EntityTypeKey) -> bool {
    matches!(
        kind,
        vt::HORSE
            | vt::DONKEY
            | vt::MULE
            | vt::SKELETON_HORSE
            | vt::ZOMBIE_HORSE
            | vt::CAMEL
            | vt::CAMEL_HUSK
            | vt::NAUTILUS
            | vt::ZOMBIE_NAUTILUS
    )
}

/// Vanilla `ServerGamePacketListenerImpl.handleMoveVehicle`: the sender's root, when it controls it and it is its last vehicle.
pub fn accepts_move_vehicle<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    sender: O,
    last_vehicle: Option<O>,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    let root = root_vehicle(g, sender);
    (root != sender && controlling(g, root, f) == Some(sender) && Some(root) == last_vehicle)
        .then_some(root)
}

/// Vanilla `LocalPlayer.tick`: the root the local player sends `MoveVehicle` for.
pub fn client_move_vehicle_root<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    local: O,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    let root = root_vehicle(g, local);
    (root != local && is_local_instance_authoritative(g, root, Side::Client, f)).then_some(root)
}

/// Vanilla `LocalPlayer.jumpableVehicle`: the directly controlled saddled jumping mount, never the root.
pub fn client_jump_vehicle<O: Copy + Eq>(
    g: &dyn RidingView<O>,
    local: O,
    f: &dyn ControlFacts<O>,
) -> Option<O> {
    direct_controlled_vehicle(g, local, f)
        .filter(|&v| is_jumpable_mount_kind(f.kind(v)) && f.saddled(v))
}

/// Vanilla `Entity.couldAcceptPassenger`: false for markers and ominous item spawners.
pub const fn accepts_passenger_kind(kind: EntityTypeKey) -> bool {
    !matches!(kind, vt::MARKER | vt::OMINOUS_ITEM_SPAWNER)
}

/// Vanilla `EntityType.canSerialize`: false for the types built with `noSave()`.
pub const fn can_serialize_vehicle_kind(kind: EntityTypeKey) -> bool {
    !matches!(
        kind,
        vt::PLAYER | vt::LEASH_KNOT | vt::LIGHTNING_BOLT | vt::FISHING_BOBBER
    )
}
