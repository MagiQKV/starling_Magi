//! The game layer's door of the move gate (#2414): who is moving, and the one gate every pusher and family tick arms a move through.
use mod_api::__private::entity_types as vt;
use mod_api::EntityTypeKey;
use std::borrow::Cow;
use sunrise_core::geometry::Vec3;
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::move_gate::MoveGate as StoreMoveGate;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_world::entity_move::MoverType;
use sunrise_world::move_gate::MoveGate;

/// Which body a move is for: the local player window, a LAN guest, or a stored entity.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum MoveWho {
    Player,
    Guest(u32),
    Entity(EntityKey),
}

impl MoveWho {
    /// The store occupant of a stored entity; players and guests live in their records, not in the entity slots.
    pub const fn occupant(self) -> Option<ServerOccupant> {
        match self {
            Self::Entity(key) => Some(ServerOccupant::Entity(key)),
            Self::Player | Self::Guest(_) => None,
        }
    }
}

impl From<EntityKey> for MoveWho {
    fn from(key: EntityKey) -> Self {
        Self::Entity(key)
    }
}

/// What the `entity_move` hook needs to know about the mover: its wire id, its type, and whether a client controls it (K14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveSubject {
    pub id: u32,
    pub kind: EntityTypeKey,
    pub client_controlled: bool,
}

impl crate::game::CommonGame<'_> {
    /// The registry name of a kind the hook names; built only when a listener asks.
    fn move_kind_name(&self, kind: EntityTypeKey) -> Cow<'static, str> {
        match kind_spec(kind) {
            Some(spec) => Cow::Borrowed(spec.id),
            None => Cow::Owned(
                self.entity_type_key_id(kind)
                    .expect("a moving entity kind has a registry name")
                    .to_string(),
            ),
        }
    }
}

pub trait MoveGateGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// Arm one physical `Entity.move` (#2414) for `who` and hand back the world gate; the caller runs the kind's physics with the movement it decided and skips it when it says so.
    fn entity_move(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        who: MoveWho,
        cause: MoverType,
        delta: Vec3,
    ) -> MoveGate {
        let subject = self.move_subject(lp, who);
        sunrise_sim::move_gate::armed_with_controlled(
            &self.loop_context,
            subject.id,
            || self.move_kind_name(subject.kind),
            cause,
            delta,
            subject.client_controlled,
        )
    }

    /// Arm one physical `Entity.move` for `who` on the store's gate, ready for `Edit::move_entity`.
    fn entity_move_store(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        who: MoveWho,
        cause: MoverType,
        delta: Vec3,
    ) -> StoreMoveGate {
        let subject = self.move_subject(lp, who);
        sunrise_sim::move_gate::arm_store_gate(
            &self.loop_context,
            subject.id,
            subject.kind,
            || self.move_kind_name(subject.kind),
            cause,
            delta,
            subject.client_controlled,
        )
    }

    /// The entity id, type and K14 control of the body a move is for.
    fn move_subject(&self, lp: &crate::game::Turn<Self::TurnSide>, who: MoveWho) -> MoveSubject {
        match who {
            MoveWho::Player => MoveSubject {
                id: lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map_or(0, |p| p.entity_id as u32),
                kind: vt::PLAYER,
                client_controlled: true,
            },
            MoveWho::Guest(conn) => MoveSubject {
                id: self.side_move_guest_entity_id(conn).unwrap_or(0),
                kind: vt::PLAYER,
                client_controlled: true,
            },
            MoveWho::Entity(key) => {
                let base = self
                    .side_entity_base(lp, key)
                    .expect("a move is armed for a live stored entity");
                let bodies = &lp.common.lv.bodies;
                let client_controlled = bodies
                    .mobs
                    .get(key)
                    .map(sunrise_sim::mobs::equine::controlled)
                    .or_else(|| {
                        bodies
                            .boats
                            .get(key)
                            .map(|_| self.side_boat_client_controlled(lp, base.id.get()))
                    })
                    .unwrap_or(false);
                MoveSubject {
                    id: base.id.get(),
                    kind: base.kind,
                    client_controlled,
                }
            }
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> MoveGateGameExt1<'__sg> for G {}

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;
