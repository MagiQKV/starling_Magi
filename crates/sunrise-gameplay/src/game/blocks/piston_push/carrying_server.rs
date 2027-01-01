//! Server-side moving-collider carrying pass (`MoveWho::Entity(_)` only, preserving
//! stacked collider forest depth ordering and `position_riders` synchronization).
use super::move_gate::MoveWho;
use sunrise_core::geometry::{Aabb, Axis, Vec3};
use sunrise_gameplay_common::game::{
    collision_source::{CollisionSourceGameExt1 as _, Mover},
    entity::Entity,
    piston_push::{
        Body, PistonPushGameExt1 as _, StepHeights,
        carrying::{Rider, SUPPORT_PROBE, support_of, upright_tilt_clearance},
    },
};
use sunrise_level::collisions::{EntityCollisions, SceneCollisions};
use sunrise_sim::store::{classes_generated::kind_spec, key::EntityKey, occupant::ServerOccupant};
use sunrise_world::{
    collision_context::CollisionContext,
    entity_move::MoverType,
    entity_obstruction::EntityIdentity,
    moving_colliders::{self, Prepared, Shove},
    world_movement::{CollisionCheckRequest, no_world_collision},
};

/// What a server carry pass works on, kept from tick to tick so a pass allocates nothing once
/// these have grown to the level's size.
#[derive(Default)]
struct Scratch {
    riders: Vec<Rider>,
    stacked: Vec<(u32, u32)>,
    order: Vec<(u32, u32)>,
    ids: Vec<u32>,
    /// Candidate face heights for clearing a tilted support under an upright body.
    heights: Vec<f64>,
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

impl crate::game::ServerGame<'_> {
    /// Server arm of [`Game::side_carry_pass`]: carries and shoves server-simulated
    /// entities (`MoveWho::Entity(_)`, excluding players and guests).
    pub(in crate::game) fn server_carry_pass(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: &Prepared,
    ) {
        if start.is_empty() || !self.server_any_collider_moved(lp, start) {
            return;
        }
        let mut scratch = SCRATCH.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
        let steps = self.push_step_heights(lp);
        scratch.riders.clear();
        self.server_collider_riders(lp, start, &steps, &mut scratch);
        if !scratch.riders.is_empty() {
            self.server_carry_in_order(lp, start, &steps, &mut scratch);
            // A passenger that owns a collider moves with its vehicle too.
            for rider in &scratch.riders {
                if let MoveWho::Entity(key) = rider.target {
                    self.position_riders_below(lp, key);
                }
            }
        }
        self.server_shove_pass(lp, start, &steps, &scratch.riders);
        SCRATCH.with(|cell| *cell.borrow_mut() = scratch);
    }

    /// `Entity.positionRider` for every passenger at any depth below the stored entity `key`, each vehicle before its own passengers.
    pub(in crate::game::server_side) fn position_riders_below(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let vehicle = ServerOccupant::Entity(key);
        let below = lp.common.lv.store.riding().all_passengers_preorder(vehicle);
        self.server_position_riders(lp, vehicle);
        for rider in below {
            self.server_position_riders(lp, rider);
        }
    }

    fn server_any_collider_moved(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        start: &Prepared,
    ) -> bool {
        start.placed().any(|p| {
            self.collider_now_frame(lp, p.id)
                .is_some_and(|now| now != p.collider.frame)
        })
    }

    fn server_carry_in_order(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: &Prepared,
        steps: &StepHeights,
        scratch: &mut Scratch,
    ) {
        scratch.order.clear();
        let mut at = 0;
        while at < scratch.riders.len() {
            let collider = scratch.riders[at].support;
            let mut depth = 0;
            let mut up = collider;
            while let Ok(i) = scratch.stacked.binary_search_by_key(&up, |&(id, _)| id) {
                up = scratch.stacked[i].1;
                depth += 1;
                if depth > start.len() as u32 || up == collider {
                    break;
                }
            }
            scratch.order.push((depth, collider));
            while at < scratch.riders.len() && scratch.riders[at].support == collider {
                at += 1;
            }
        }
        scratch.order.sort_unstable();
        let mut stand_grid = None;
        let mut wave = 0;
        let mut at = 0;
        while at < scratch.order.len() {
            wave = wave.max(scratch.order[at].0);
            let now = self.placed_moving_colliders(lp);
            {
                let _scope =
                    moving_colliders::Scope::enter_level(self.collider_level(lp), now.clone());
                while at < scratch.order.len() && scratch.order[at].0 <= wave {
                    let collider = scratch.order[at].1;
                    let first = scratch.riders.partition_point(|r| r.support < collider);
                    let count = scratch.riders[first..]
                        .iter()
                        .take_while(|r| r.support == collider)
                        .count();
                    self.server_carry_riders_of(
                        lp,
                        collider,
                        start,
                        &now,
                        steps,
                        first..first + count,
                        scratch,
                        &mut stand_grid,
                    );
                    at += 1;
                }
            }
            wave += 1;
        }
    }

    fn server_collider_riders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: &Prepared,
        steps: &StepHeights,
        scratch: &mut Scratch,
    ) {
        scratch.riders.clear();
        scratch.stacked.clear();
        scratch.ids.clear();
        scratch.ids.extend(start.placed().map(|p| p.id));
        scratch.ids.sort_unstable();
        let Some(reach) = start
            .placed()
            .filter_map(|p| p.collider.world_bounds())
            .reduce(Aabb::union_bounds)
        else {
            return;
        };
        let probe = Vec3::new(SUPPORT_PROBE, SUPPORT_PROBE, SUPPORT_PROBE);
        for target in self.push_targets(lp, reach.inflate(probe)) {
            if !matches!(target, MoveWho::Entity(_)) {
                continue;
            }
            let Some(body) = self.push_body(lp, target, None, steps) else {
                continue;
            };
            if !body.on_ground {
                continue;
            }
            let (id, no_physics, rides) = self.server_carry_facts(lp, target);
            if no_physics || rides {
                continue;
            }
            if let Some(support) = support_of(start, body.bounds, id) {
                scratch.riders.push(Rider {
                    target,
                    id,
                    support,
                });
            }
        }
        scratch.riders.sort_unstable_by_key(|r| r.support);
        for rider in &scratch.riders {
            if scratch.ids.binary_search(&rider.id).is_ok() {
                scratch.stacked.push((rider.id, rider.support));
            }
        }
        scratch.stacked.sort_unstable();
    }

    /// The entity id of a server-carried body, whether it has no physics, and whether it rides.
    pub(in crate::game::server_side) fn server_carry_facts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
    ) -> (u32, bool, bool) {
        match target {
            MoveWho::Entity(key) => {
                let Some(base) = lp.common.lv.store.base(key) else {
                    return (0, true, false);
                };
                let id = base.id.get();
                let no_physics = self
                    .common
                    .pushed_no_physics(lp.common.lv.store.view(), target);
                (id, no_physics, self.push_root(lp, target) != Some(id))
            }
            MoveWho::Player | MoveWho::Guest(_) => (0, true, false),
        }
    }

    fn server_carry_riders_of(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        collider: u32,
        start: &Prepared,
        now: &Prepared,
        steps: &StepHeights,
        riders: std::ops::Range<usize>,
        scratch: &mut Scratch,
        stand_grid: &mut Option<sunrise_sim::entities::ObstacleGrid>,
    ) {
        let Some(before) = start.placed().find(|p| p.id == collider) else {
            return;
        };
        let Some(after) = now.placed().find(|p| p.id == collider) else {
            return;
        };
        let turned = !before.collider.frame.same_turn(&after.collider.frame);
        for rider in &scratch.riders[riders] {
            let Some(body) = self.push_body(lp, rider.target, None, steps) else {
                continue;
            };
            let centre = body.bounds.center();
            let contact = Vec3::new(centre.x, body.bounds.min(Axis::Y), centre.z);
            let rigid = after
                .collider
                .frame
                .to_world(before.collider.frame.to_local(contact))
                .subtract(contact);
            let carried = if turned {
                upright_tilt_clearance(&after.collider, body.bounds, rigid, &mut scratch.heights)
            } else {
                rigid
            };
            if carried.length_squared() >= 1.0e-18 {
                let _shove = Shove::enter(rider.id, collider);
                self.move_pushed_body(
                    lp,
                    MoverType::Carried,
                    rider.target,
                    body,
                    carried,
                    false,
                    stand_grid,
                );
            }
            let grounded =
                self.push_body(lp, rider.target, None, steps)
                    .is_some_and(|after_body| {
                        self.carried_body_grounded(lp, rider.target, rider.id, after_body)
                    });
            if let MoveWho::Entity(key) = rider.target {
                self.set_carried_ground(lp, key, grounded);
            }
        }
    }

    /// `Entity.setOnGroundWithMovement` of a carried body: its family column's ground flag, mirrored onto its base.
    fn set_carried_ground(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        grounded: bool,
    ) {
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        let Some(family) = kind_spec(base.kind).map(|spec| spec.family) else {
            return;
        };
        sunrise_gameplay_common::level_body!(
            walked, get_mut, lp.common.lv.bodies, family, key,
            mob = mut(lp.common.lv.bodies.mobs.get_mut(key).and_then(|mob| {
                let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
                Some(sunrise_sim::mobs::MobEntityMut { mob, synced })
            })),
            body => body.set_piston_on_ground(&mut base, grounded)
        );
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_on_ground(grounded);
        }
    }

    /// Collision inspection of the post-carry body and a downward support probe. A body that is
    /// already intersecting a block/entity/collider or has nothing under it is not grounded.
    fn carried_body_grounded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: MoveWho,
        id: u32,
        body: Body,
    ) -> bool {
        let entities = match target {
            MoveWho::Player => self.entity_collisions(lp, Mover::Player),
            MoveWho::Entity(key) => {
                let Some(base) = lp.common.lv.store.base(key) else {
                    return false;
                };
                self.pushed_entity_colliders(lp, base.kind, body.bounds)
            }
            MoveWho::Guest(_) => Vec::new(),
        };
        let mut collisions = EntityCollisions::with_border(
            SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            },
            lp.common.lv.border.geometry(),
            [body.position.x, body.position.z],
        );
        collisions.entities = &entities;
        let mut clear = |bounds| {
            no_world_collision(
                &mut collisions,
                CollisionCheckRequest {
                    entity: EntityIdentity(u64::from(id)),
                    context: CollisionContext::position(body.bounds.min(Axis::Y)),
                    bounds,
                    candidate_budget: 1_000_000,
                },
            )
        };
        clear(body.bounds).is_ok_and(|clear| clear)
            && clear(body.bounds.move_by(Vec3::new(0.0, -SUPPORT_PROBE, 0.0)))
                .is_ok_and(|clear| !clear)
    }
}
