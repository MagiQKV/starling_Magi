//! The game's inputs to `EntityGetter.getEntityCollisions`: the entity lists, the spatial
//! queries and the stand's root-vehicle grid, offered to the one rule in
//! `sunrise_client::entity_solids` (which a mob's own move reads too).
use super::{boats_common::Boat, commands_common::Target, minecarts::Minecart};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::{
    entity_solids::{Candidate, Mover as Rule, Side, SolidKind, Solids},
    store::{base::EntityBase, key::EntityKey},
};

/// The mover asking, as the game's callers name it.
#[derive(Clone, Copy)]
pub enum Mover {
    /// The window's player.
    Player,
    /// Any player that is not riding, by the height of its feet: a guest the server holds.
    PlayerAt { feet_y: f64 },
    /// A mover that is neither a player nor a vehicle: an item, a stand, an orb, TNT, a
    /// falling block, a body a piston pushes.
    Passive,
    /// Minecart `id` within `area`.
    Cart { id: u32, area: Aabb },
    /// Boat `id` within `area`.
    Boat { id: u32, area: Aabb },
}

/// A boat as a solid, in the box a client's copy takes from its `entity_size` answer.
pub fn boat(
    copy_box: impl FnOnce(u32, Vec3, Aabb) -> Aabb,
    base: &EntityBase,
    b: &Boat,
) -> Candidate {
    let (id, position) = (base.id.get(), base.position());
    let bounds = copy_box(id, position, b.bounds_at(position));
    Candidate::fixed(SolidKind::Boat, id, bounds)
}

/// [`boat`] for a minecart.
pub fn cart(
    copy_box: impl FnOnce(u32, Vec3, Aabb) -> Aabb,
    base: &EntityBase,
    c: &Minecart,
) -> Candidate {
    let (id, position) = (base.id.get(), base.position());
    let bounds = copy_box(id, position, c.bounds_at(position));
    Candidate::fixed(SolidKind::Cart, id, bounds)
}

/// A player the rule may offer; the rule never reads its id.
pub fn player(bounds: Aabb) -> Candidate {
    Candidate::fixed(SolidKind::Player, 0, bounds)
}

/// What a moving cart at `position` asks about: two blocks around itself.
pub fn cart_reach(c: &Minecart, position: Vec3) -> Aabb {
    c.bounds_at(position).inflate(Vec3::new(2.0, 2.0, 2.0))
}

pub trait CollisionSourceGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// The boxes of the solid entities for `mover`, in the order its inputs are read.
    fn entity_collisions(&self, lp: &crate::game::Turn<Self::TurnSide>, mover: Mover) -> Vec<Aabb> {
        let mut boxes = Vec::new();
        self.each_solid(lp, mover, |c, _| boxes.push(c.bounds));
        boxes
    }

    /// Asks the rule about every entity `mover` may meet, and hands the solid ones to `each`
    /// with the key of its mob.
    fn each_solid(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        mover: Mover,
        mut each: impl FnMut(&Candidate, Option<EntityKey>),
    ) {
        let (rule, area) = match mover {
            Mover::Player => {
                let Some(p) = lp.common.pl.player.as_ref() else {
                    return;
                };
                (
                    Rule::Player {
                        feet_y: p.position.y,
                        riding: self.side_player_vehicle(lp),
                        side: if self.side_has_remote() {
                            Side::Client
                        } else {
                            Side::Server
                        },
                    },
                    None,
                )
            }
            Mover::PlayerAt { feet_y } => (
                Rule::Player {
                    feet_y,
                    riding: None,
                    side: Side::Server,
                },
                None,
            ),
            Mover::Passive => (Rule::Passive, None),
            Mover::Cart { id, area } => (Rule::Cart { id }, Some(area)),
            Mover::Boat { id, area } => (
                Rule::Boat {
                    id,
                    root: self.side_boat_collision_root(lp, id, Target::Boat(id)),
                },
                Some(area),
            ),
        };
        let solids = Solids::new(rule, area);
        struct SideRides<'a, G, T> {
            game: &'a G,
            lp: &'a T,
        }
        impl<'a, G> sunrise_sim::mobs::MobRides for SideRides<'_, G, crate::game::Turn<G::TurnSide>>
        where
            G: crate::game::SideGame<'a>,
        {
            fn vehicle(&self, id: u32) -> Option<u32> {
                self.game.side_entity_vehicle(self.lp, id)
            }
            fn first_passenger(&self, id: u32) -> Option<u32> {
                self.game.side_first_passenger(self.lp, id)
            }
            fn passenger_count(&self, id: u32) -> usize {
                usize::from(self.game.side_first_passenger(self.lp, id).is_some())
            }
        }
        let rides = SideRides { game: self, lp };
        match mover {
            Mover::Player | Mover::PlayerAt { .. } | Mover::Passive => {
                for (key, m) in lp.common.lv.bodies.mobs.iter() {
                    if !solids.takes(m.solid_kind()) {
                        continue;
                    }
                    let (Some(base), Some(synced)) = (
                        self.side_entity_base(lp, key),
                        self.side_mob_synced(lp, key),
                    ) else {
                        continue;
                    };
                    let c = m.solid_candidate(base, synced, &rides);
                    if solids.accepts(&c, || None) {
                        each(&c, Some(key));
                    }
                }
                for (key, b) in lp.common.lv.bodies.boats.iter() {
                    let Some(base) = self.side_entity_base(lp, key) else {
                        continue;
                    };
                    let b = boat(
                        |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                        base,
                        b,
                    );
                    if solids.accepts(&b, || None) {
                        each(&b, None);
                    }
                }
            }
            Mover::Cart { .. } | Mover::Boat { .. } => {
                self.side_vehicle_solids(lp, mover, &solids, &mut each);
            }
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CollisionSourceGameExt1<'__sg> for G {}

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::side_ops::player::PlayerSideGameExt as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
