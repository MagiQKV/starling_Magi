//! Server-side piston, shulker lid, block-push-up, and forced entity move passes.
use super::move_gate::MoveWho;
use crate::game::lan_crafting::NO_RECORD;
use crate::game::server_side::minecarts_server::CartHit;
use mod_api::__private::entity_types as vt;
use mod_api::EntityId;
use mod_api::EntityTypeKey;
use sunrise_core::geometry::{
    Aabb, Axis, COLLISION_EPSILON, Direction, ShapeOp, Vec3, entity_collision_bounds,
};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::collision_source::Mover;
use sunrise_gameplay_common::game::entity::Entity;
use sunrise_gameplay_common::game::piston_push::{
    Body, Lid, Push, PushTarget, ShulkerPush, StepHeights, first_axis_direction, pushed_movement,
    shulker_lid,
};
use sunrise_gameplay_common::game::tnt_common::PrimedTnt;
use sunrise_level::collisions::{PowderSnowSubject, SceneCollisions, with_piston_noclip};
use sunrise_sim::entity_rules::EntityRules as _;
use sunrise_sim::lan::PlayerBodies as _;
use sunrise_sim::motion::MotionWorld;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::entity_store::{EntityStore, FamilyBody};
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::move_gate::{MoveGate as StoreMoveGate, MoveOutcome, MoveRecord};
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::query::{QueryControl, QueryHit, QueryRoute, visit_store};
use sunrise_world::collision_context::CollisionContext;
use sunrise_world::{
    entity_move::{MoverType, different},
    level::data::PushReaction,
    move_gate::MoveGate,
    piston_push,
};

/// What a placed or refused push left behind, for the family's tail of `Entity.move`.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct StoredMove {
    pub mover: MoverType,
    pub from: Vec3,
    pub wanted: Vec3,
    pub moved: Vec3,
    pub placed: bool,
    pub no_physics: bool,
}

fn family_in(store: &EntityStore<ServerOccupant>, key: EntityKey) -> Option<Family> {
    store
        .base(key)
        .and_then(|base| kind_spec(base.kind))
        .map(|spec| spec.family)
}

fn kind_in(store: &EntityStore<ServerOccupant>, key: EntityKey) -> Option<EntityTypeKey> {
    store.base(key).map(|base| base.kind)
}

fn is_vehicle_family(family: Option<Family>) -> bool {
    matches!(family, Some(Family::Boat | Family::Cart))
}

fn made_a_move(wanted: Vec3, moved: Vec3) -> bool {
    moved.length_squared() > 1.0e-7 || wanted.length_squared() - moved.length_squared() < 1.0e-7
}

/// Runs `$out` on the nonliving body `$key` holds in `$family`'s column, borrowed by `$get`; None for another family.
macro_rules! nonliving_body {
    ($bodies:expr, $family:expr, $key:expr, $get:ident, $e:ident => $out:expr) => {
        sunrise_gameplay_common::level_body!(
            nonliving, $get, $bodies, $family, $key, mob = none, $e => $out
        )
    };
}

/// `Entity.move`'s collision flags and support for a nonliving body placed at `base`; whether it ends on the ground.
fn record_pushed_ground<T: Entity>(
    body: &mut T,
    base: &mut EntityBase,
    motion: sunrise_sim::motion::BodyMotion<'_>,
    (wanted, moved): (Vec3, Vec3),
    authoritative: bool,
    (context, subject): (CollisionContext<'_>, Option<PowderSnowSubject<'_>>),
) -> bool {
    let bounds = body.bounds(base);
    match body.ground_state(base) {
        Some(mut ground) => {
            motion.record_move(
                sunrise_sim::motion::BodyCollision {
                    footprint: (base.position(), bounds),
                    movement: (wanted, moved),
                    authoritative,
                    context,
                    subject,
                },
                &mut ground,
            );
            body.set_ground_state(base, ground);
        }
        None => body.set_piston_on_ground(base, wanted.y < 0.0 && wanted.y != moved.y),
    }
    body.on_ground(base)
}

impl crate::game::ServerGame<'_> {
    /// Server arm of [`Game::side_push_piston_entities`].
    pub(in crate::game) fn server_push_piston_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pushes: Vec<Push>,
    ) {
        let mut pricked = Vec::new();
        let index = self.common.build_piston_index(&lp.common);
        let steps = self.push_step_heights(lp);
        let targets = self.piston_push_targets(lp, &pushes, &steps);
        for push in pushes {
            let pos = push.0;
            self.push_for_piston(lp, push, &targets, &steps, &mut pricked);
            self.common
                .advance_piston_collision(&mut lp.common, pos, &index);
        }
        self.hurt_cactus_pricked_vehicles(lp, pricked);
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for a boat or a minecart: every cactus its box touches from `start` to `end` pricks it, even when the push moved it nowhere.
    pub(in crate::game) fn piston_cactus_contact(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
        start: Aabb,
        end: Aabb,
        pricked: &mut Vec<EntityKey>,
    ) {
        let MoveWho::Entity(key) = target else {
            return;
        };
        if !is_vehicle_family(family_in(&lp.common.lv.store, key)) {
            return;
        }
        let eps = f64::from(1.0e-5_f32);
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let facts = self.common.res.facts();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    if &*facts.get(lp.common.lv.world.block(x, y, z)).name == "minecraft:cactus" {
                        pricked.push(key);
                    }
                }
            }
        }
    }

    /// `Entity.hurt(cactus, 1)` for the vehicles `piston_cactus_contact` found, in the order of their pushes.
    pub(in crate::game) fn hurt_cactus_pricked_vehicles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pricked: Vec<EntityKey>,
    ) {
        for key in pricked {
            match family_in(&lp.common.lv.store, key) {
                Some(Family::Boat) => {
                    self.hurt_boat(lp, key, 1.0, false);
                }
                Some(Family::Cart) => {
                    self.hurt_cart(lp, key, 1.0, false, false, CartHit::default());
                }
                _ => {}
            }
        }
    }

    /// The bodies any of this tick's moving blocks can reach, in `push_targets` order.
    pub(in crate::game) fn piston_push_targets(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pushes: &[Push],
        steps: &StepHeights,
    ) -> Vec<PushTarget> {
        let Some(reach) = pushes
            .iter()
            .map(|(p, ..)| {
                let low = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
                Aabb::new(
                    low.add_vector(Vec3::new(-2.0, -2.0, -2.0)),
                    low.add_vector(Vec3::new(3.0, 3.0, 3.0)),
                )
            })
            .reduce(|a, b| a.union_bounds(b))
        else {
            return Vec::new();
        };
        let at = pushes[0].0;
        self.push_targets(lp, reach)
            .into_iter()
            .filter(|&target| {
                self.piston_body(lp, target, Some(at), steps)
                    .is_some_and(|body| body.bounds.intersects(reach))
            })
            .filter_map(|target| self.stable_push_target(lp, target))
            .collect()
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for entity-sensing blocks.
    pub(in crate::game) fn piston_block_triggers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: Aabb,
        end: Aabb,
    ) {
        let eps = 1.0e-5;
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let behaviours = self.common.res.behaviours();
        let mut sensing = Vec::new();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    if behaviours.senses_entities(lp.common.lv.world.block(x, y, z)) {
                        sensing.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        if sensing.is_empty() {
            return;
        }
        self.with_level(lp, |b, level, ticks| {
            for pos in sensing {
                b.entity_inside(level, ticks, pos);
            }
        });
    }

    /// `Entity.applyEffectsFromBlocks` over one `MoveRecord` of a stored entity: entity-sensing blocks, the family's own block effects and a cactus's prick.
    pub(in crate::game) fn apply_move_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        record: &MoveRecord,
        pricked: &mut Vec<EntityKey>,
    ) {
        let Some(end) = record.bounds else {
            return;
        };
        let start = end.move_by(Vec3::ZERO.subtract(record.displacement()));
        self.piston_family_effects(lp, key, record.from_pos);
        self.piston_block_triggers(lp, start, end);
        self.piston_cactus_contact(lp, MoveWho::Entity(key), start, end, pricked);
    }

    /// An opening lid's push on the server (`ShulkerBoxBlockEntity` / `Shulker`).
    pub fn lid_push(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        lid: Lid,
        area: Aabb,
        movement: Vec3,
    ) {
        let steps = self.push_step_heights(lp);
        let root = self.lid_root(lp, lid);
        let mut stand_grid = None;
        let targets: Vec<_> = self
            .push_targets(lp, area)
            .into_iter()
            .filter_map(|target| self.stable_push_target(lp, target))
            .collect();
        targets.into_iter().for_each(|selected| {
            let Some(target) = self.resolve_push_target(lp, selected) else {
                return;
            };
            let body = match lid {
                Lid::Box => self.piston_body(lp, target, None, &steps),
                Lid::Shulker(_) => self.push_body(lp, target, None, &steps),
            };
            let Some(body) = body else {
                return;
            };
            if !body.bounds.intersects(area) {
                return;
            }
            let no_physics = self
                .common
                .pushed_no_physics(lp.common.lv.store.view(), target);
            if self.lid_spares(lp, lid, root, target, no_physics) {
                return;
            }
            self.move_pushed_body(
                lp,
                lid.mover(),
                target,
                body,
                movement,
                no_physics,
                &mut stand_grid,
            );
        });
        self.lid_breaks_attached(lp, area, root);
    }

    /// `ShulkerBoxBlockEntity.moveCollidedEntities` for the one box that ticks now, run inline as vanilla does, every move through `Edit::move_entity`.
    pub(in crate::game) fn push_shulker_box_inline(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        push: ShulkerPush,
    ) {
        let (_, facing, lid) = push;
        let (movement, area) = shulker_lid(facing, lid);
        self.lid_push(lp, Lid::Box, area, movement);
    }

    /// The root vehicle of a shulker whose lid pushes; none for a box.
    pub(in crate::game) fn lid_root(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        lid: Lid,
    ) -> Option<u32> {
        let id = lid.shulker()?;
        let shulker = lp.common.lv.store.by_id(EntityId::new(id)?)?;
        let root = lp.common.lv.store.riding().root_of(shulker);
        self.occupant_wire(lp, root)
    }

    /// Whether a shulker's lid spares a body it meets.
    pub(in crate::game) fn lid_spares(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        lid: Lid,
        root: Option<u32>,
        target: MoveWho,
        no_physics: bool,
    ) -> bool {
        let is_shulker = matches!(target, MoveWho::Entity(key) if kind_in(&lp.common.lv.store, key) == Some(vt::SHULKER));
        lid.spares(root, is_shulker, self.push_root(lp, target), no_physics)
    }

    /// `BlockAttachedEntity.move`: a lid that moves a painting, an item frame (not a fixed one) or a cushion breaks it on the server.
    pub(in crate::game) fn lid_breaks_attached(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        area: Aabb,
        root: Option<u32>,
    ) {
        let mut hits = Vec::new();
        visit_store(
            lp.common.lv.store.view(),
            area,
            QueryRoute::Untyped { except: None },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                    hits.push(key);
                }
                QueryControl::Continue
            },
        );
        for key in hits {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let id = base.id.get();
            match family_in(&lp.common.lv.store, key) {
                Some(Family::Painting) => {
                    self.break_painting_by(lp, key, false, None);
                }
                Some(Family::ItemFrame) => {
                    if !self.item_frame_is_fixed(lp, key) {
                        self.break_frame_by(lp, key, None);
                    }
                }
                Some(Family::Cushion) if root != Some(id) => {
                    self.break_cushion_by(lp, key, None);
                }
                _ => {}
            }
        }
    }

    /// The id of the lowest vehicle under a pushed body on the server.
    pub(in crate::game) fn push_root(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
    ) -> Option<u32> {
        let occupant = match target {
            MoveWho::Entity(key) => ServerOccupant::Entity(key),
            MoveWho::Player | MoveWho::Guest(_) => {
                self.level_occupant(lp, self.stable_push_target(lp, target)?.id)?
            }
        };
        let riding = lp.common.lv.store.riding();
        if !matches!(target, MoveWho::Entity(_)) && riding.vehicle_of(occupant).is_none() {
            return None;
        }
        self.occupant_wire(lp, riding.root_of(occupant))
    }

    /// `Entity.move(mover, movement)` for a lid's push, collider carry/shove, or mod `move_by`.
    pub(in crate::game) fn move_pushed_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mover: MoverType,
        target: MoveWho,
        body: Body,
        movement: Vec3,
        no_physics: bool,
        stand_grid: &mut Option<sunrise_sim::entities::ObstacleGrid>,
    ) {
        match target {
            MoveWho::Player => {
                let _ = self.server_move_local_player(lp, mover, movement, false);
                return;
            }
            MoveWho::Entity(key)
                if matches!(
                    family_in(&lp.common.lv.store, key),
                    Some(Family::ArmorStand)
                ) =>
            {
                self.shoves_armor_stand(lp, key, mover, movement, stand_grid);
                return;
            }
            _ => {}
        }
        let Some(selected) = self.stable_push_target(lp, target) else {
            return;
        };
        let mut gate = self.entity_move_store(lp, target, mover, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.resolved();
        let mut pricked = Vec::new();
        match target {
            MoveWho::Guest(conn) => {
                let Ok(moved) =
                    self.collide_pushed(lp, &mut gate, selected.id, None, &body, movement, &[])
                else {
                    return;
                };
                if made_a_move(movement, moved) {
                    self.place_guest(lp, conn, moved);
                }
            }
            MoveWho::Entity(key) => {
                self.move_pushed_stored(
                    lp,
                    selected,
                    key,
                    &mut gate,
                    &body,
                    (mover, movement, no_physics),
                    &mut pricked,
                );
            }
            MoveWho::Player => {}
        }
        self.hurt_cactus_pricked_vehicles(lp, pricked);
    }

    /// The lid and native arm of `Entity.move` for a stored entity: collide, place through the store, finish the family's tail, then the block effects of the record.
    fn move_pushed_stored(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selected: PushTarget,
        key: EntityKey,
        gate: &mut StoreMoveGate,
        body: &Body,
        (mover, movement, no_physics): (MoverType, Vec3, bool),
        pricked: &mut Vec<EntityKey>,
    ) {
        if no_physics {
            self.place_without_physics(
                lp,
                selected,
                key,
                gate,
                body.bounds,
                mover,
                movement,
                pricked,
            );
            return;
        }
        let family = family_in(&lp.common.lv.store, key);
        let kind = kind_in(&lp.common.lv.store, key).expect("a pushed stored entity has a base");
        let lid_move = matches!(mover, MoverType::ShulkerBox | MoverType::Shulker);
        let entities = if lid_move && matches!(family, Some(Family::Boat)) {
            let area = entity_collision_bounds(movement, body.bounds, body.step_height).inflate(
                Vec3::new(COLLISION_EPSILON, COLLISION_EPSILON, COLLISION_EPSILON),
            );
            self.entity_collisions(
                lp,
                Mover::Boat {
                    id: selected.id,
                    area,
                },
            )
        } else {
            self.pushed_entity_colliders(lp, kind, body.bounds)
        };
        let collision = self.living_support_collision(lp, key);
        let Ok(moved) =
            self.collide_pushed(lp, gate, selected.id, collision, body, movement, &entities)
        else {
            return;
        };
        let placed = made_a_move(movement, moved);
        let record = if placed {
            self.place_stored(lp, key, gate)
        } else {
            None
        };
        let Some(key) = self.resolve_stored(lp, selected) else {
            return;
        };
        let tail = StoredMove {
            mover,
            from: body.position,
            wanted: movement,
            moved,
            placed,
            no_physics: false,
        };
        let Some(key) = self.finish_stored_move(lp, selected, key, tail) else {
            return;
        };
        self.release_after_block_move(lp, key);
        if let Some(record) = record {
            self.apply_move_effects(lp, key, &record, pricked);
        }
    }

    /// `Entity.move` with `noPhysics`: `setPos` the whole way, then the family's tail and the effects of the record.
    fn place_without_physics(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selected: PushTarget,
        key: EntityKey,
        gate: &mut StoreMoveGate,
        before: Aabb,
        mover: MoverType,
        movement: Vec3,
        pricked: &mut Vec<EntityKey>,
    ) {
        gate.resolve(movement, Some(before.move_by(movement)));
        let from = lp
            .common
            .lv
            .store
            .base(key)
            .map_or(Vec3::ZERO, |base| base.position());
        let record = self.place_stored(lp, key, gate);
        let Some(key) = self.resolve_stored(lp, selected) else {
            return;
        };
        let tail = StoredMove {
            mover,
            from,
            wanted: movement,
            moved: movement,
            placed: true,
            no_physics: true,
        };
        let Some(key) = self.finish_stored_move(lp, selected, key, tail) else {
            return;
        };
        self.release_after_block_move(lp, key);
        if let Some(record) = record {
            self.apply_move_effects(lp, key, &record, pricked);
        }
    }

    /// A mod's `Entity.move(cause, movement)` for the stored entity `key`.
    pub fn move_listed_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        cause: MoverType,
        movement: Vec3,
    ) -> Vec3 {
        let target = MoveWho::Entity(key);
        let selected = self
            .stable_push_target(lp, target)
            .expect("listed move target");
        let from = lp
            .common
            .lv
            .store
            .base(key)
            .expect("listed move target")
            .position();
        let body = self
            .common
            .listed_body(lp.common.lv.store.view(), &lp.common.lv.bodies, key, None)
            .expect("listed move target");
        let no_physics = self
            .common
            .pushed_no_physics(lp.common.lv.store.view(), target);
        let is_stand = matches!(
            family_in(&lp.common.lv.store, key),
            Some(Family::ArmorStand)
        );
        if no_physics {
            let mut gate = self.entity_move_store(lp, target, cause, movement);
            let mut pricked = Vec::new();
            if !gate.skipped() {
                let delta = gate.resolved();
                self.place_without_physics(
                    lp,
                    selected,
                    key,
                    &mut gate,
                    body.bounds,
                    cause,
                    delta,
                    &mut pricked,
                );
            } else if let Some(key) = self.resolve_stored(lp, selected) {
                self.release_after_block_move(lp, key);
            }
            self.hurt_cactus_pricked_vehicles(lp, pricked);
        } else if let Some(direction) = (cause == MoverType::Piston)
            .then(|| first_axis_direction(movement))
            .flatten()
        {
            let mut pricked = Vec::new();
            self.move_pushed(
                lp,
                target,
                body.bounds,
                [body.position.x, body.position.z],
                body.step_height,
                body.on_ground,
                movement,
                direction,
                &mut pricked,
            );
            self.hurt_cactus_pricked_vehicles(lp, pricked);
        } else {
            let stand = is_stand
                .then(|| lp.common.lv.store.base(key).map(|base| base.velocity))
                .flatten();
            self.move_pushed_body(lp, cause, target, body, movement, false, &mut None);
            if let Some(velocity) = stand
                && let Some(MoveWho::Entity(key)) = self.resolve_push_target(lp, selected)
                && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key)
            {
                actor.set_velocity(velocity);
            }
        }
        match self.resolve_stored(lp, selected) {
            Some(key) => lp
                .common
                .lv
                .store
                .base(key)
                .map_or(Vec3::ZERO, |base| base.position())
                .subtract(from),
            None => Vec3::ZERO,
        }
    }

    pub(in crate::game) fn push_for_piston(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (pos, piston, new_progress): Push,
        targets: &[PushTarget],
        steps: &StepHeights,
        pricked: &mut Vec<EntityKey>,
    ) {
        let delta_progress = f64::from(new_progress - piston.progress);
        if delta_progress <= 0.0 {
            return;
        }
        let Some(bindings) = self.common.collision.pistons() else {
            return;
        };
        let Ok(state) = bindings.collision_related_state(piston.shape_state()) else {
            return;
        };
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        let Ok(shape) =
            self.common
                .collision
                .collision_shape(&mut scene, state, [pos.x, pos.y, pos.z])
        else {
            return;
        };
        if shape.is_empty() {
            return;
        }
        let movement = piston.movement_direction();
        let boxes: Vec<Aabb> = shape.boxes().to_vec();
        let facts = self.common.res.facts();
        let slime = &*facts.get(piston.moved_state).name == "minecraft:slime_block";
        let honey = &*facts.get(piston.moved_state).name == "minecraft:honey_block";
        let sticky_top = if honey {
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            self.common
                .collision
                .collision_shape(&mut scene, piston.moved_state, [pos.x, pos.y, pos.z])
                .ok()
                .and_then(|s| s.bounds())
                .map_or(0.0, |b| b.max_position().y)
        } else {
            0.0
        };

        let search = shape.bounds().map(|bounds| {
            piston_push::movement_search_area(
                piston_push::move_by_position_and_progress(pos, bounds, piston.shape_state()),
                movement,
                delta_progress,
            )
        });
        targets.iter().copied().for_each(|selected| {
            let Some(target) = self.resolve_push_target(lp, selected) else {
                return;
            };
            let Some(body) = self.piston_body(lp, target, Some(pos), steps) else {
                return;
            };
            if search.is_some_and(|area| !area.intersects(body.bounds)) {
                return;
            }
            let amount = piston_push::collided_amount(
                &boxes,
                pos,
                piston.shape_state(),
                new_progress,
                movement,
                body.bounds,
            );
            if slime && search.is_some_and(|area| area.intersects(body.bounds)) {
                self.bounce(lp, target, movement);
            }
            if amount > 0.0 {
                let step = piston_push::step_vector(movement);
                let before = body.bounds;
                self.move_pushed(
                    lp,
                    target,
                    before,
                    [body.position.x, body.position.z],
                    body.step_height,
                    body.on_ground,
                    step.scale(amount),
                    movement,
                    pricked,
                );
                if !piston.extending
                    && piston.source
                    && let Some(target) = self.resolve_push_target(lp, selected)
                    && let Some(after) = self.piston_body(lp, target, Some(pos), steps)
                    && let Some(fix) = piston_push::fix_within_piston_base(
                        pos,
                        after.bounds,
                        movement,
                        delta_progress,
                    )
                {
                    let back = piston_push::step_vector(movement.opposite());
                    self.move_pushed(
                        lp,
                        target,
                        after.bounds,
                        [after.position.x, after.position.z],
                        after.step_height,
                        after.on_ground,
                        back.scale(fix),
                        movement,
                        pricked,
                    );
                }
            }
        });
        if honey && movement.normal()[1] == 0 {
            let area = piston_push::sticky_area(pos, piston.shape_state(), sticky_top);
            for &selected in targets {
                let Some(target) = self.resolve_push_target(lp, selected) else {
                    continue;
                };
                let Some(body) = self.piston_body(lp, target, Some(pos), steps) else {
                    continue;
                };
                if piston_push::sticky_entity_selected(
                    area,
                    body.bounds,
                    body.piston_reaction,
                    body.on_ground,
                    body.supported,
                    body.position,
                ) {
                    self.move_pushed(
                        lp,
                        target,
                        body.bounds,
                        [body.position.x, body.position.z],
                        body.step_height,
                        body.on_ground,
                        piston_push::step_vector(movement).scale(delta_progress),
                        movement,
                        pricked,
                    );
                }
            }
        }
    }

    pub(in crate::game) fn stable_push_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hint: MoveWho,
    ) -> Option<PushTarget> {
        let id = match hint {
            MoveWho::Player => lp.common.pl.player.as_ref()?.entity_id as u32,
            MoveWho::Guest(conn) => self.server.lan.as_ref()?.hub.guest(conn)?.entity_id as u32,
            MoveWho::Entity(key) => lp
                .common
                .lv
                .store
                .base(key)
                .filter(|base| !base.is_removed())?
                .id
                .get(),
        };
        Some(PushTarget { hint, id })
    }

    pub(in crate::game) fn resolve_push_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        PushTarget { hint, id }: PushTarget,
    ) -> Option<MoveWho> {
        match hint {
            MoveWho::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| p.entity_id as u32 == id)
                .map(|_| hint),
            MoveWho::Guest(conn) => {
                let hub = &self.server.lan.as_ref()?.hub;
                hub.guest(conn)
                    .filter(|g| g.entity_id as u32 == id && hub.here(lp.lv.hub_level(), g))
                    .map(|_| hint)
            }
            MoveWho::Entity(key) => lp
                .common
                .lv
                .store
                .base(key)
                .filter(|base| !base.is_removed() && base.id.get() == id)
                .map(|_| hint),
        }
    }

    /// The still-live stored entity a pick resolves to.
    fn resolve_stored(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        selected: PushTarget,
    ) -> Option<EntityKey> {
        match self.resolve_push_target(lp, selected)? {
            MoveWho::Entity(key) => Some(key),
            MoveWho::Player | MoveWho::Guest(_) => None,
        }
    }

    /// `Entity.getStepHeight` for each body, read once.
    pub(in crate::game) fn push_step_heights(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> StepHeights {
        let player = lp
            .common
            .pl
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:step_height").ok())
            .map_or(0.6, |v| v as f32);
        let mut guests = std::collections::HashMap::new();
        if let Some(host) = self.server.lan.as_ref() {
            let mut players = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            for g in host.hub.guests.iter() {
                let step = players
                    .body_parts(g.player)
                    .expect(NO_RECORD)
                    .body
                    .motion_mut()
                    .and_then(|m| m.attribute("minecraft:step_height").ok())
                    .map_or(0.6, |v| v as f32);
                guests.insert(g.conn, step);
            }
        }
        StepHeights { player, guests }
    }

    /// The bodies a moving block can run into within `reach`: the local player, LAN guests, then stored entities in vanilla section order.
    pub(in crate::game) fn push_targets(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        reach: Aabb,
    ) -> Vec<MoveWho> {
        let mut targets = Vec::new();
        if lp.common.pl.player.is_some() {
            targets.push(MoveWho::Player);
        }
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        if let Some(host) = self.server.lan.as_ref() {
            let level = lp.lv.hub_level();
            targets.extend(
                host.hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                    .filter(|g| host.hub.here(level, g) && g.loaded && !g.body.death.dead)
                    .map(|g| MoveWho::Guest(g.conn)),
            );
        }
        visit_store(
            lp.common.lv.store.view(),
            reach,
            QueryRoute::Untyped { except: None },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                    targets.push(MoveWho::Entity(key));
                }
                QueryControl::Continue
            },
        );
        targets
    }

    /// Pistons and shulker boxes skip bodies that ignore piston reactions.
    pub(in crate::game) fn piston_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
        pos: Option<BlockPos>,
        steps: &StepHeights,
    ) -> Option<Body> {
        let body = match target {
            MoveWho::Entity(key)
                if pos.is_some()
                    && matches!(
                        family_in(&lp.common.lv.store, key),
                        Some(Family::ArmorStand)
                    ) =>
            {
                self.common
                    .listed_body(lp.common.lv.store.view(), &lp.common.lv.bodies, key, pos)
            }
            _ => self.push_body(lp, target, pos, steps),
        }?;
        (body.piston_reaction != PushReaction::IgnoreEntity).then_some(body)
    }

    /// What the push needs from a live, non-spectating body.
    pub(in crate::game) fn push_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
        pos: Option<BlockPos>,
        steps: &StepHeights,
    ) -> Option<Body> {
        match target {
            MoveWho::Player => {
                let p = lp.common.pl.player.as_ref()?;
                if p.spectator {
                    return None;
                }
                Some(Body {
                    bounds: p.bounds(),
                    position: p.position,
                    on_ground: p.ground.on_ground,
                    step_height: steps.player,
                    piston_reaction: PushReaction::PushPull,
                    supported: pos.is_some() && p.ground.supporting_block == pos,
                })
            }
            MoveWho::Guest(conn) => {
                let host = self.server.lan.as_ref()?;
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let g = sunrise_sim::lan::GuestRead::of(
                    host.hub.guests.iter().find(|g| g.conn == conn)?,
                    &players,
                )?;
                if g.body.death.dead || g.spectator() {
                    return None;
                }
                let p = g.position();
                Some(Body {
                    bounds: g.dimensions().bounds(Vec3::new(p[0], p[1], p[2])),
                    position: Vec3::new(p[0], p[1], p[2]),
                    on_ground: g.body.body.on_ground(),
                    step_height: steps.guests.get(&conn).copied().unwrap_or(0.6),
                    piston_reaction: PushReaction::PushPull,
                    supported: g
                        .body
                        .body
                        .motion()
                        .is_some_and(|m| pos.is_some() && m.ground.supporting_block == pos),
                })
            }
            MoveWho::Entity(key) => {
                let store = &lp.common.lv.store;
                let alive = store.base(key).is_some_and(|base| !base.is_removed())
                    && !store.body(key).is_some_and(FamilyBody::is_dead_or_dying);
                alive
                    .then(|| {
                        self.common
                            .listed_body(store.view(), &lp.common.lv.bodies, key, pos)
                    })
                    .flatten()
            }
        }
    }

    /// The collision of a pushed body of a stored entity, built once per move.
    fn collide_pushed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        gate: &mut StoreMoveGate,
        mover: u32,
        collision: Option<(
            sunrise_world::collision_context::CollisionContext<'_>,
            sunrise_level::collisions::PowderSnowSubject<'_>,
        )>,
        body: &Body,
        movement: Vec3,
        entities: &[Aabb],
    ) -> sunrise_game_data::Result<Vec3> {
        pushed_movement(
            gate,
            mover,
            SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: collision.map(|(_, subject)| subject),
            },
            lp.common.lv.border.geometry(),
            [body.position.x, body.position.z],
            body.bounds,
            movement,
            body.step_height,
            body.on_ground,
            collision.map(|(context, _)| context),
            entities,
        )
    }

    /// `Entity.move(MoverType.PISTON, movement)` for one pushed entity.
    pub fn move_pushed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: MoveWho,
        before: Aabb,
        at: [f64; 2],
        step_height: f32,
        on_ground: bool,
        movement: Vec3,
        piston_direction: Direction,
        pricked: &mut Vec<EntityKey>,
    ) {
        let cause = MoverType::Piston;
        if target == MoveWho::Player {
            with_piston_noclip(piston_direction, || {
                let _ = self.server_move_local_player(lp, cause, movement, false);
            });
            let after = lp.common.pl.player.as_ref().map_or(before, |p| p.bounds());
            self.piston_block_triggers(lp, before, after);
            self.piston_cactus_contact(lp, target, before, after, pricked);
            return;
        }
        let Some(selected) = self.stable_push_target(lp, target) else {
            return;
        };
        let from = match target {
            MoveWho::Entity(key) => lp
                .common
                .lv
                .store
                .base(key)
                .map_or(Vec3::ZERO, |base| base.position()),
            _ => Vec3::ZERO,
        };
        let mut gate = self.entity_move_store(lp, target, cause, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.resolved();
        let Some(limited) = self.limit_piston(lp, target, movement) else {
            return;
        };
        if limited == Vec3::ZERO {
            with_piston_noclip(piston_direction, || {
                if let MoveWho::Entity(key) = target {
                    self.release_after_block_move(lp, key);
                    let at = lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .map_or(Vec3::ZERO, |base| base.position());
                    self.piston_family_effects(lp, key, at);
                }
                self.piston_block_triggers(lp, before, before);
                if let Some(target) = self.resolve_push_target(lp, selected) {
                    self.piston_cactus_contact(lp, target, before, before, pricked);
                }
            });
            return;
        }
        let body = Body {
            bounds: before,
            position: Vec3::new(at[0], before.min_position().y, at[1]),
            on_ground,
            step_height,
            piston_reaction: PushReaction::PushPull,
            supported: false,
        };
        let entities = match target {
            MoveWho::Entity(key) => {
                self.piston_family_prepare(lp, key);
                let kind =
                    kind_in(&lp.common.lv.store, key).expect("a pushed stored entity has a base");
                self.pushed_entity_colliders(lp, kind, before)
            }
            _ => Vec::new(),
        };
        with_piston_noclip(piston_direction, || {
            let collision = match target {
                MoveWho::Entity(key) => self.living_support_collision(lp, key),
                _ => None,
            };
            let resolved = self
                .collide_pushed(
                    lp,
                    &mut gate,
                    selected.id,
                    collision,
                    &body,
                    limited,
                    &entities,
                )
                .unwrap_or(Vec3::ZERO);
            let moved = made_a_move(limited, resolved);
            if moved {
                match target {
                    MoveWho::Entity(key) => {
                        self.place_stored(lp, key, &gate);
                    }
                    MoveWho::Guest(conn) => self.place_guest(lp, conn, resolved),
                    MoveWho::Player => {}
                }
            }
            let after = if moved {
                before.move_by(resolved)
            } else {
                before
            };
            let Some(key) = self.resolve_stored(lp, selected) else {
                self.piston_block_triggers(lp, before, after);
                return;
            };
            let tail = StoredMove {
                mover: cause,
                from,
                wanted: limited,
                moved: resolved,
                placed: moved,
                no_physics: false,
            };
            if let Some(key) = self.finish_stored_move(lp, selected, key, tail) {
                self.release_after_block_move(lp, key);
                if family_in(&lp.common.lv.store, key) == Some(Family::Tnt) {
                    self.finish_tnt_piston_move(lp, key, from);
                } else {
                    self.piston_family_effects(lp, key, from);
                }
            }
            self.piston_block_triggers(lp, before, after);
            if let Some(target) = self.resolve_push_target(lp, selected) {
                self.piston_cactus_contact(lp, target, before, after, pricked);
            }
        });
    }

    /// `Entity.limitPistonMovement`: each axis may travel at most 0.51 blocks per game tick.
    pub(in crate::game) fn limit_piston(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: MoveWho,
        movement: Vec3,
    ) -> Option<Vec3> {
        match target {
            MoveWho::Guest(conn) => {
                let time = self.level_data.game_time;
                let host = self.server.lan.as_mut()?;
                let mut players = crate::game::server_side::players::ServerPlayers::new(
                    &mut self.server.players,
                    &mut lp.common.pl,
                    &mut lp.pl,
                );
                host.hub
                    .guests
                    .motion_mut(conn, &mut players)?
                    .piston
                    .limit(movement, || Ok::<i64, ()>(time))
                    .ok()
            }
            MoveWho::Entity(key) => self
                .common
                .limit_listed_piston(&mut lp.common, key, movement),
            MoveWho::Player => unreachable!("local player limits its own move"),
        }
    }

    /// Place a stored entity through the store with the gate's resolved movement; the record of the move when it moved.
    fn place_stored(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        gate: &StoreMoveGate,
    ) -> Option<MoveRecord> {
        match self
            .edit_server(lp)
            .move_entity(ServerOccupant::Entity(key), gate)
        {
            MoveOutcome::Moved(record) => Some(record),
            MoveOutcome::Skipped | MoveOutcome::Missing => None,
        }
    }

    /// Place a LAN guest's body by `movement`, then tell the sections.
    fn place_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        movement: Vec3,
    ) {
        let id = self.server.lan.as_ref().and_then(|host| {
            let g = host.hub.guest(conn)?;
            let mut players = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            let mut body = players.body_parts(g.player)?;
            let mut at = body.body.view().position();
            for (slot, delta) in at.iter_mut().zip(movement.components()) {
                *slot += delta;
            }
            body.body.set_position(at);
            Some(g.entity_id as u32)
        });
        if let Some(id) = id {
            self.entity_section_moved_id(lp, id);
            self.tell_entity_sections(lp);
        }
    }

    /// `AbstractArrow.move` with a mover other than the arrow itself: after `Entity.move`, a stuck arrow or trident with nothing within 0.06 starts falling.
    pub(in crate::game) fn release_after_block_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(bounds) = self.arrow_release_bounds(lp, key) else {
            return;
        };
        let clear = self.common.piston_release_clear(&lp.common, bounds);
        self.release_arrow_after_piston(lp, key, clear);
    }

    /// The box a stuck arrow or trident `key` checks for blocks before it falls; none for anything else or one not stuck.
    fn arrow_release_bounds(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<Aabb> {
        let lv = &lp.common.lv;
        let pos = lv.store.base(key)?.position();
        match family_in(&lv.store, key)? {
            Family::Projectile => lv.bodies.projectiles.get(key)?.piston_release_bounds(pos),
            Family::Trident => lv.bodies.tridents.get(key)?.piston_release_bounds(pos),
            _ => None,
        }
    }

    /// `AbstractArrow.startFalling` for a stuck arrow or trident `key` when `clear`, drawn from its own random.
    fn release_arrow_after_piston(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        clear: bool,
    ) {
        let lv = &mut lp.common.lv;
        let Some(family) = family_in(&lv.store, key) else {
            return;
        };
        let Some(mut velocity) = lv.store.base(key).map(|base| base.velocity) else {
            return;
        };
        let random = lv
            .store
            .random_mut(key)
            .expect("a live projectile keeps its random");
        match family {
            Family::Projectile => {
                if let Some(p) = lv.bodies.projectiles.get_mut(key) {
                    p.release_after_piston(&mut velocity, random, clear);
                }
            }
            Family::Trident => {
                if let Some(t) = lv.bodies.tridents.get_mut(key) {
                    t.release_after_piston(&mut velocity, random, clear);
                }
            }
            _ => return,
        }
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)` for the families with block effects of their own.
    fn piston_family_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        from: Vec3,
    ) {
        match family_in(&lp.common.lv.store, key) {
            Some(Family::Tnt) => self.tnt_piston_block_effects(lp, key, from),
            Some(Family::Projectile) => self.projectile_piston_block_effects(lp, key, from),
            _ => {}
        }
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)` for projectile `key`: cobweb-like blocks it crossed make it stuck, and a loose one meets the bubble columns on its way.
    fn projectile_piston_block_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        from: Vec3,
    ) {
        let lv = &mut lp.common.lv;
        let (Some(base), Some(p)) = (lv.store.base(key), lv.bodies.projectiles.get_mut(key)) else {
            return;
        };
        let (pos, mut velocity) = (base.position(), base.velocity);
        let end = p.bounds_at(pos);
        let start = end.move_by(from.subtract(pos));
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z))
            .add_vector(Vec3::new(1.0e-5, 1.0e-5, 1.0e-5));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z))
            .subtract(Vec3::new(1.0e-5, 1.0e-5, 1.0e-5));
        let facts = self.common.res.facts();
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    let name = &facts.get(lv.world.block(x, y, z)).name;
                    if let Some(stuck) = sunrise_sim::projectiles::stuck_speed_of(name) {
                        p.stuck_speed = stuck;
                    }
                }
            }
        }
        if p.arrow.as_ref().is_some_and(|arrow| arrow.in_ground) {
            return;
        }
        let (world, registry, collision) = (
            &lv.world,
            self.common.pack.assets.registry,
            self.common.collision,
        );
        p.bubble_surfaces.clear();
        p.bubble_columns_since(pos, &mut velocity, from, |at| {
            sunrise_sim::motion::bubble_column_at(
                world,
                registry,
                facts,
                collision,
                BlockPos::new(at[0], at[1], at[2]),
            )
            .map(|column| (column.drag, column.surface))
        });
        let tops = std::mem::take(&mut p.bubble_surfaces);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
        for [x, y, z] in tops {
            self.bubble_column_particles(lp, BlockPos::new(x, y, z));
        }
    }

    /// The start of `Entity.move(PISTON, …)`: a projectile drops a pending stuck multiplier with its speed, and primed TNT uses its own up from rest.
    fn piston_family_prepare(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let lv = &mut lp.common.lv;
        let Some(mut velocity) = lv.store.base(key).map(|base| base.velocity) else {
            return;
        };
        let stopped = match family_in(&lv.store, key) {
            Some(Family::Projectile) => lv.bodies.projectiles.get_mut(key).is_some_and(|p| {
                let stuck = p.stuck_speed.length_squared() > 1.0e-7;
                if stuck {
                    p.stuck_speed = Vec3::ZERO;
                    velocity = Vec3::ZERO;
                }
                stuck
            }),
            Some(Family::Tnt) => lv
                .bodies
                .tnts
                .get_mut(key)
                .is_some_and(|t| t.take_stuck(&mut velocity).is_some()),
            _ => false,
        };
        if stopped && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
    }

    /// The context and powder-snow subject a pushed mob, armor stand or primed TNT collides with; none for a body that collides as a plain entity.
    fn living_support_collision<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<(CollisionContext<'a>, PowderSnowSubject<'a>)> {
        let lv = &lp.common.lv;
        let base = lv.store.base(key)?;
        let tags = &self.items().entity_type_tags;
        let (context, subject) = match family_in(&lv.store, key)? {
            Family::Mob => {
                let (context, subject) = sunrise_sim::mobs::Mob::support_collision(
                    lv.bodies.mobs.get(key)?,
                    base,
                    Some(tags),
                );
                (context, Some(subject))
            }
            Family::ArmorStand => {
                Entity::support_collision(lv.bodies.armor_stands.get(key)?, base, tags)
            }
            Family::Tnt => Entity::support_collision(lv.bodies.tnts.get(key)?, base, tags),
            _ => return None,
        };
        Some((context, subject.unwrap_or_default()))
    }

    /// The family's tail of `Entity.move` once the push placed or refused `key`: fall resets, the recorded ground, the fall check and the restitution; the key while the entity still stands.
    fn finish_stored_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selected: PushTarget,
        key: EntityKey,
        tail: StoredMove,
    ) -> Option<EntityKey> {
        let StoredMove {
            mover,
            from,
            wanted,
            moved,
            placed,
            no_physics,
        } = tail;
        let family = family_in(&lp.common.lv.store, key)?;
        let lid_boat =
            family == Family::Boat && matches!(mover, MoverType::ShulkerBox | MoverType::Shulker);
        if no_physics {
            if lid_boat {
                self.record_boat_lid_movement(lp, key, moved);
            }
            return Some(key);
        }
        match family {
            Family::Mob => {
                self.finish_pushed_mob(lp, key, (wanted, moved));
                return self.resolve_stored(lp, selected);
            }
            Family::General => {
                return self.finish_general_move(lp, selected, key, from, (wanted, moved), placed);
            }
            Family::ArmorStand => {
                self.finish_pushed_stand(lp, key, (wanted, moved));
                return Some(key);
            }
            _ => {}
        }
        let id = lp.common.lv.store.base(key)?.id.get();
        let boat_simulates =
            family == Family::Boat && self.server_boat_can_simulate_movement(lp, id);
        if lid_boat && placed {
            let fall = lp.common.lv.bodies.boats.get(key).map(|b| {
                self.common
                    .vehicle_fall_reset(&lp.common, b.fall_distance, from, moved)
            });
            if let (Some(fall), Some(b)) = (fall, lp.common.lv.bodies.boats.get_mut(key)) {
                b.fall_distance = fall;
            }
            self.record_boat_lid_movement(lp, key, moved);
        }
        let authoritative = if family == Family::Boat {
            boat_simulates
        } else {
            self.common.is_logical_server()
        };
        self.record_pushed_move(
            lp,
            key,
            family,
            (mover, from),
            (wanted, moved),
            authoritative,
        );
        if lid_boat && boat_simulates {
            let pos = lp.common.lv.store.base(key)?.position();
            let fall = lp
                .common
                .lv
                .bodies
                .boats
                .get(key)
                .map(|b| self.common.boat_fall(&lp.common, b, pos, moved.y));
            if let (Some(fall), Some(b)) = (fall, lp.common.lv.bodies.boats.get_mut(key)) {
                b.fall_distance = fall;
            }
        }
        self.finish_body_move(
            lp,
            selected,
            key,
            family,
            from,
            (wanted, moved),
            boat_simulates,
        )
    }

    /// The ground `Entity.move` records for the nonliving body `key` after a push, mirrored onto its base.
    fn record_pushed_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        family: Family,
        (mover, from): (MoverType, Vec3),
        movement: (Vec3, Vec3),
        authoritative: bool,
    ) {
        let lv = &mut lp.common.lv;
        let Some(mut base) = lv.store.base(key).copied() else {
            return;
        };
        let (id, at) = (base.id.get(), base.position());
        let collision = match family {
            Family::Item => lv
                .bodies
                .items
                .get(key)
                .map(|item| (item.collision_context(id, at), None)),
            Family::Tnt if mover == MoverType::Piston => lv.bodies.tnts.get(key).map(|t| {
                (
                    PrimedTnt::collision_context(id, from),
                    Some(t.powder_snow_subject()),
                )
            }),
            _ => None,
        }
        .unwrap_or_else(|| {
            (
                sunrise_sim::motion::BodyMotion::entity_context(id, at),
                None,
            )
        });
        let motion = sunrise_sim::motion::BodyMotion {
            world: &lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        let Some(on_ground) = nonliving_body!(lv.bodies, family, key, get_mut, body => {
            record_pushed_ground(body, &mut base, motion, movement, authoritative, collision)
        }) else {
            return;
        };
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_on_ground(on_ground);
        }
    }

    /// `Entity.move`'s fall check and `restituteMovementAfterCollisions` for the nonliving body `key`; the key while it stands.
    fn finish_body_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selected: PushTarget,
        key: EntityKey,
        family: Family,
        from: Vec3,
        (wanted, moved): (Vec3, Vec3),
        boat_simulates: bool,
    ) -> Option<EntityKey> {
        let server = self.common.is_logical_server();
        let Some(base) = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|base| !base.is_removed())
            .copied()
        else {
            return Some(key);
        };
        let (id, feet) = (base.id.get(), base.position());
        let effect = {
            let side = server_game_side!(lp; self);
            let motion = self.common.body_motion(&lp.common, &side);
            nonliving_body!(lp.common.lv.bodies, family, key, get, body => {
                body.ground_state(&base).map(|ground| motion.legacy_contact(feet, &ground))
            })
            .flatten()
        };
        let Some(effect) = effect else {
            return Some(key);
        };
        if server {
            match family {
                Family::Tnt => {
                    let fell = lp.common.lv.bodies.tnts.get_mut(key).map(|t| {
                        (
                            t.check_fall_damage(moved.y),
                            t.fall_distance,
                            t.bounds_at(feet),
                        )
                    });
                    if let Some((landed, fall, bounds)) = fell {
                        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                            actor.set_fall_distance(fall);
                        }
                        if landed {
                            self.nonliving_fall_on(lp, id, feet, effect);
                            self.post_landing_event(lp, feet, bounds, false);
                        }
                    }
                }
                Family::Falling => self.finish_falling_piston_move(lp, key, moved),
                Family::Cart => {
                    let mut cart = lp.common.lv.bodies.carts.get(key)?.clone();
                    let (distance, landing) =
                        self.cart_move_fall(lp, &cart, (id, feet), from, moved);
                    cart.fall_distance = distance;
                    if let Some(live) = lp.common.lv.bodies.carts.get_mut(key) {
                        live.fall_distance = distance;
                    }
                    if !self.finish_cart_landing(lp, landing, effect, |game, lp, power| {
                        game.explode_cart(lp, key, &mut cart, power)
                    }) {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let key = self.resolve_stored(lp, selected)?;
        let can_simulate = match family {
            Family::Boat => boat_simulates,
            Family::Cart => server,
            _ => true,
        };
        if !can_simulate
            || !(wanted.y != moved.y
                || different(wanted.x, moved.x)
                || different(wanted.z, moved.z))
        {
            return Some(key);
        }
        let base = *lp.common.lv.store.base(key)?;
        let drag = match family {
            Family::Boat => 1.0_f32,
            Family::Cart => 0.95_f32,
            _ => 0.98_f32,
        };
        let boat_name = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .map(|b| b.shared_type_name());
        let kind = match family {
            Family::Boat => boat_name.as_deref()?,
            Family::Cart => lp.common.lv.bodies.carts.get(key)?.kind.id(),
            Family::Projectile => lp.common.lv.bodies.projectiles.get(key)?.entity_type(),
            Family::Item => "minecraft:item",
            Family::Orb => "minecraft:experience_orb",
            Family::Falling => "minecraft:falling_block",
            Family::Tnt => "minecraft:tnt",
            Family::Rocket => "minecraft:firework_rocket",
            Family::Trident => "minecraft:trident",
            Family::Mob
            | Family::ArmorStand
            | Family::ItemFrame
            | Family::Painting
            | Family::Cushion
            | Family::Knot
            | Family::EyeOfEnder
            | Family::Hook
            | Family::Bolt
            | Family::Crystal
            | Family::Fangs
            | Family::OminousSpawner
            | Family::Cloud
            | Family::Dragon
            | Family::Other
            | Family::General => return Some(key),
        };
        let (gravity, body_fall) = nonliving_body!(lp.common.lv.bodies, family, key, get, body => {
            (body.get_gravity(), body.body_fall_distance())
        })?;
        // Items and orbs keep `Entity.fallDistance` on their base.
        let fall = match family {
            Family::Item | Family::Orb => base.fall_distance,
            _ => body_fall,
        };
        let response = {
            let side = server_game_side!(lp; self);
            self.common.body_motion(&lp.common, &side).restitute(
                (id, kind),
                sunrise_sim::motion::BodyMove {
                    wanted,
                    moved,
                    effect,
                },
                gravity,
                drag,
                base.velocity,
                fall,
            )
        };
        let velocity = self.server_finish_body_restitution(lp, (id, kind), feet, response);
        let key = self.resolve_stored(lp, selected)?;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
        Some(key)
    }

    /// `Entity.move`'s end for a pushed mob: its blocked axes, then on the side that simulates it (or after a vertical push) its support and `restituteMovementAfterCollisions`.
    fn finish_pushed_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (wanted, moved): (Vec3, Vec3),
    ) {
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            m.ground.horizontal_collision =
                different(wanted.x, moved.x) || different(wanted.z, moved.z);
        }
        let authoritative = self.common.is_logical_server()
            && self.with_ride_facts(lp, |facts, graph| {
                facts.can_simulate_server(graph, ServerOccupant::Entity(key))
            });
        if !authoritative && wanted.y.abs() <= 0.0 {
            return;
        }
        let (Some(mut m), Some(mut base)) = (
            lp.common.lv.bodies.mobs.get(key).cloned(),
            lp.common.lv.store.base(key).copied(),
        ) else {
            return;
        };
        let mut lent = match sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world) {
            Ok(lent) => lent,
            Err(refusal) => {
                log::warn!(
                    "Sunrise: pushed mob restitution skipped, level random is lent: {refusal:?}"
                );
                return;
            }
        };
        let (Some(cold), Some(body)) = (lp.common.lv.store.cold(key), lp.common.lv.store.body(key))
        else {
            return;
        };
        let Some(mut synced) = sunrise_sim::mobs::MobSyncedWork::lend(&base, cold, body) else {
            return;
        };
        let mut paused_hurt = None;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let w = mob_at.mob_world_base(&[]);
            let rides = self.mob_rides(lp);
            let mut level = sunrise_sim::health::DamageLevel::lent(
                &lp.common.lv.world,
                self.common.level_data.game_time,
                self.common.pack.assets.registry,
                &mut lent,
                Some(self.items()),
                Some(&self.common.pack.block_registries),
                &self.common.damage_hooks,
                server_damage_tags!(self),
                &rides,
            )
            .with_clocks(self.common.ui.clocks.loot_values())
            .with_variants(self.world_variants())
            .with_reads(crate::game::entity_server::hit_reads_of!(lp; self))
            .with_mob_hurt_handoff(&mut paused_hurt);
            m.update_pushed_support(&mut base, &w, wanted, moved);
            if authoritative {
                m.restitute_movement(&mut base, &mut synced, &w, &mut level, wanted, moved);
            }
        }));
        if let Err(refusal) = lent.give_back(&mut lp.common.lv.world) {
            log::error!(
                "Sunrise: pushed mob restitution could not settle the level random: {refusal:?}"
            );
        }
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
        if let Some(slot) = lp.common.lv.bodies.mobs.get_mut(key) {
            *slot = m;
        }
        self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        if let Some(hit) = paused_hurt
            && lp.common.lv.bodies.mobs.contains(hit.key)
        {
            let victim = hit.key;
            self.server.paused_mob_hurt.0 = Some(hit);
            self.finish_mob_damage_at(lp, victim);
        }
    }

    /// `Entity.move`'s end for a pushed armor stand: its blocked axes and retained support, mirrored onto its base; a stand skips nonliving restitution.
    fn finish_pushed_stand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (wanted, moved): (Vec3, Vec3),
    ) {
        let server = self.common.is_logical_server();
        let tags = &self.items().entity_type_tags;
        let lv = &mut lp.common.lv;
        let (Some(base), Some(stand)) = (lv.store.base(key), lv.bodies.armor_stands.get_mut(key))
        else {
            return;
        };
        let mut base = *base;
        stand.ground.horizontal_collision =
            different(wanted.x, moved.x) || different(wanted.z, moved.z);
        if server || wanted.y.abs() > 0.0 {
            let _ = Entity::update_retained_ground(
                stand,
                &mut base,
                &lv.world,
                self.common.collision,
                tags,
                wanted.y < 0.0 && wanted.y != moved.y,
                Some(moved),
            );
        }
        let on_ground = stand.ground.on_ground;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_on_ground(on_ground);
        }
    }

    /// A general row's end of `Entity.move`: a placed move's fall-reset ray, the flags and the fall check, then restitution and the block speed factor; the key while it stands.
    fn finish_general_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selected: PushTarget,
        key: EntityKey,
        from: Vec3,
        (wanted, moved): (Vec3, Vec3),
        placed: bool,
    ) -> Option<EntityKey> {
        let row = lp.common.lv.bodies.general.get(key)?;
        if row.no_physics {
            return Some(key);
        }
        if placed && row.fall_distance != 0.0 && moved.length_squared() >= 1.0 {
            let motion = self.common.res.motion();
            let facts = self.common.res.facts();
            let world = &lp.common.lv.world;
            let hit = sunrise_sim::entities::fall_reset_hit(
                world,
                &motion.fluids,
                |p| {
                    motion
                        .fall_reset
                        .contains(&*facts.get(world.block(p.x, p.y, p.z)).name)
                },
                from,
                moved,
            );
            if hit {
                lp.common.lv.bodies.general.get_mut(key)?.fall_distance = 0.0;
            }
        }
        let row = lp.common.lv.bodies.general.get_mut(key)?;
        row.finish_move(wanted, moved);
        let (on_ground, fall, gravity) = (row.on_ground, row.fall_distance, row.get_gravity());
        let kind =
            sunrise_gameplay_common::game::general::general_type_catalog().key(row.type_slot);
        let base = *lp.common.lv.store.base(key)?;
        let (id, feet) = (base.id.get(), base.position());
        let collided =
            wanted.y != moved.y || different(wanted.x, moved.x) || different(wanted.z, moved.z);
        let velocity = if collided {
            let response = {
                let side = server_game_side!(lp; self);
                let motion = self.common.body_motion(&lp.common, &side);
                let ground =
                    sunrise_world::ground_support::GroundState::from_ground_flag(on_ground);
                let effect = motion.legacy_contact(feet, &ground);
                motion.restitute(
                    (id, kind),
                    sunrise_sim::motion::BodyMove {
                        wanted,
                        moved,
                        effect,
                    },
                    gravity,
                    0.98_f32,
                    base.velocity,
                    fall,
                )
            };
            self.server_finish_body_restitution(lp, (id, kind), feet, response)
        } else {
            base.velocity
        };
        let key = self.resolve_stored(lp, selected)?;
        let mut velocity = velocity;
        {
            let side = server_game_side!(lp; self);
            self.common
                .body_motion(&lp.common, &side)
                .apply_block_speed(feet, &mut velocity);
        }
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
            actor.set_on_ground(on_ground);
        }
        Some(key)
    }

    /// `causeBounce`: a slime block sets the velocity along the movement axis.
    pub(in crate::game) fn bounce(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: MoveWho,
        movement: Direction,
    ) {
        match target {
            MoveWho::Player => {
                if let Some(p) = lp.common.pl.player.as_mut() {
                    p.velocity = piston_push::bounce_velocity(movement, p.velocity);
                }
            }
            MoveWho::Guest(conn) => {
                let mut players = crate::game::server_side::players::ServerPlayers::new(
                    &mut self.server.players,
                    &mut lp.common.pl,
                    &mut lp.pl,
                );
                if let Some(host) = self.server.lan.as_mut()
                    && let Some(motion) = host.hub.guests.motion_mut(conn, &mut players)
                {
                    motion.velocity = piston_push::bounce_velocity(movement, motion.velocity);
                }
            }
            MoveWho::Entity(key) => {
                if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                    let velocity = actor.base().velocity;
                    actor.set_velocity(piston_push::bounce_velocity(movement, velocity));
                }
            }
        }
    }

    /// Server arm of [`Game::side_move_local_player`]: `Entity.move(mover, …)` with acting-guest landing handoff.
    pub(in crate::game) fn server_move_local_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mover: MoverType,
        movement: Vec3,
        auto_jump: bool,
    ) -> sunrise_game_data::Result<Option<Vec3>> {
        use sunrise_sim::landing::PlayerLandingPause;

        let Some(player) = lp.common.pl.player.as_ref() else {
            return Ok(None);
        };
        let (before, id, conn, dim) = (
            player.position,
            player.entity_id,
            self.server.players.actor_conn(),
            lp.common.lv.dim(),
        );
        macro_rules! motion_phase {
            ($world:ident, $body:expr) => {{
                if self.server.players.actor_conn() != conn || lp.common.lv.dim() != dim {
                    return Ok(None);
                }
                let entities = self.entity_collisions(lp, Mover::Player);
                let section_scope = self.player_section_scope(lp);
                let Some(player) = lp.common.pl.player.as_mut().filter(|p| p.entity_id == id)
                else {
                    return Ok(None);
                };
                let side = server_game_side!(lp; self);
                let _sections =
                    section_scope.map(|scope| scope.begin(&mut self.common.native_lifecycle));
                let mut $world = MotionWorld {
                    side: &side,
                    entities: &entities,
                    player,
                    scene: &mut lp.common.lv.world,
                    assets: &self.common.pack.assets,
                    collision_binding: self.common.collision,
                    resources: self.common.motion,
                    game_time: self.common.level_data.game_time,
                    health_rules: self.common.level_data.health_rules,
                    health: &self.common.health_resources,
                    loop_context: &self.common.loop_context,
                    damage_hooks: &self.common.damage_hooks,
                    tag_items: Some(server_world_items!(self)),
                    damage_tags: server_damage_tags!(self),
                    block_registries: Some(&self.common.pack.block_registries),
                };
                $body
            }};
        }
        let pause = motion_phase!(
            world,
            world.move_ordinary(
                &mut MoveGate::new(),
                mover,
                movement,
                auto_jump,
                conn.is_some(),
            )
        )?;
        if let Some(pause) = pause {
            let landing = match pause.landing {
                PlayerLandingPause::Trample(trample) => {
                    self.trample_farmland(lp, id as u32, true, trample);
                    motion_phase!(world, world.finish_trample_fall(trample))?
                }
                PlayerLandingPause::Damage(landing) => Some(landing),
            };
            if let Some(landing) = landing {
                if self.finish_guest_damage_before_resume(lp).is_err() {
                    return Ok(None);
                }
                motion_phase!(world, {
                    world.finish_guest_landing(landing)?;
                    pause.movement.finish(&mut world)
                })?;
            } else {
                motion_phase!(world, pause.movement.finish(&mut world))?;
            }
        }
        Ok(lp
            .common
            .pl
            .player
            .as_ref()
            .map(|player| player.position.subtract(before)))
    }

    /// `Block.pushEntitiesUp(old, new, level, pos)` before the block at `pos` changes.
    pub(in crate::game) fn push_entities_up(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        old: sunrise_world::registry::BlockStateId,
        new: sunrise_world::registry::BlockStateId,
        write: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> bool,
    ) -> bool {
        if new == old {
            return write(self, lp);
        }
        let at = [pos.x, pos.y, pos.z];
        let shape = |state| {
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            self.common
                .collision
                .collision_shape(&mut scene, state, at)
                .ok()
        };
        let (Some(old_shape), Some(new_shape)) = (shape(old), shape(new)) else {
            return write(self, lp);
        };
        let Ok(added) = old_shape.join_unoptimized(&new_shape, ShapeOp::ONLY_SECOND) else {
            return write(self, lp);
        };
        let added = added.moved(Vec3::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
        ));
        let Some(bounds) = added.bounds() else {
            return write(self, lp);
        };
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let mut lift: Vec<_> = self
            .push_targets(lp, bounds)
            .into_iter()
            .filter_map(|target| {
                let (body, id) = match target {
                    MoveWho::Player => {
                        let p = lp.common.pl.player.as_ref().filter(|p| !p.spectator)?;
                        (p.bounds(), p.entity_id as u32)
                    }
                    MoveWho::Guest(conn) if Some(conn) != self.server.players.actor_conn() => {
                        let g = sunrise_sim::lan::GuestRead::of(
                            self.server.lan.as_ref()?.hub.guest(conn)?,
                            &records,
                        )
                        .filter(|g| !g.spectator())?;
                        let [x, y, z] = g.position();
                        (
                            g.dimensions().bounds(Vec3::new(x, y, z)),
                            g.entity_id as u32,
                        )
                    }
                    MoveWho::Guest(_) => return None,
                    MoveWho::Entity(key) => {
                        let base = lp
                            .common
                            .lv
                            .store
                            .base(key)
                            .filter(|base| !base.is_removed())?;
                        (lp.common.lv.store.bounds(key)?, base.id.get())
                    }
                };
                body.intersects(bounds)
                    .then_some((PushTarget { hint: target, id }, None))
            })
            .collect();
        for &mut (selected, ref mut moved) in &mut lift {
            let Some(target) = self.resolve_push_target(lp, selected) else {
                continue;
            };
            let body = match target {
                MoveWho::Player => lp.common.pl.player.as_ref().unwrap().bounds(),
                MoveWho::Guest(conn) => {
                    let records = crate::game::server_side::players::ServerPlayersRef::new(
                        &self.server.players,
                        &lp.common.pl,
                        &lp.pl,
                    );
                    let g = sunrise_sim::lan::GuestRead::of(
                        self.server.lan.as_ref().unwrap().hub.guest(conn).unwrap(),
                        &records,
                    )
                    .expect(NO_RECORD);
                    let [x, y, z] = g.position();
                    g.dimensions().bounds(Vec3::new(x, y, z))
                }
                MoveWho::Entity(key) => lp
                    .common
                    .lv
                    .store
                    .bounds(key)
                    .expect("a lifted stored entity has bounds"),
            };
            let dy = 1.0 + added.collide(Axis::Y, body.move_by(Vec3::new(0.0, 1.0, 0.0)), -1.0);
            let from = match target {
                MoveWho::Player => {
                    let p = lp.common.pl.player.as_mut().unwrap();
                    let from = p.position;
                    p.position.y += dy;
                    from
                }
                MoveWho::Guest(conn) => {
                    let key = self
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(conn)
                        .unwrap()
                        .player;
                    let mut players = crate::game::server_side::players::ServerPlayers::new(
                        &mut self.server.players,
                        &mut lp.common.pl,
                        &mut lp.pl,
                    );
                    let mut body = players.body_parts(key).expect(NO_RECORD);
                    let [x, y, z] = body.body.view().position();
                    body.body.set_position([x, y + dy, z]);
                    Vec3::new(x, y, z)
                }
                MoveWho::Entity(key) => {
                    let from = lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .expect("a lifted stored entity has a base")
                        .position();
                    self.edit_server(lp).set_position(
                        ServerOccupant::Entity(key),
                        Vec3::new(from.x, from.y + dy, from.z),
                    );
                    from
                }
            };
            let to = [from.x, from.y + dy, from.z];
            // The client hears it before the section listeners hear the move, so a teleport they make lands after it.
            let told = self.tell_lift(lp, target, to, dy);
            let queued = self.acting_teleport_seq(lp, target);
            *moved = Some(Lifted {
                from,
                to,
                told,
                queued,
            });
            if !matches!(target, MoveWho::Entity(_)) {
                self.entity_section_moved_id(lp, selected.id);
            }
        }
        if write(self, lp) {
            return true;
        }
        for (selected, moved) in lift.into_iter().rev() {
            let Some(Lifted {
                from,
                to,
                told,
                queued,
            }) = moved
            else {
                continue;
            };
            let Some(target) = self.resolve_push_target(lp, selected) else {
                continue;
            };
            // A guest a listener has teleported since stands where it was sent, or will be at its turn's end.
            if told.is_some_and(|id| self.lift_counter(target) != Some(id))
                || self.acting_teleport_seq(lp, target) != queued
            {
                continue;
            }
            match target {
                MoveWho::Player => lp.common.pl.player.as_mut().unwrap().position = from,
                MoveWho::Guest(conn) => {
                    let key = self
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(conn)
                        .unwrap()
                        .player;
                    let mut players = crate::game::server_side::players::ServerPlayers::new(
                        &mut self.server.players,
                        &mut lp.common.pl,
                        &mut lp.pl,
                    );
                    players
                        .body_parts(key)
                        .expect(NO_RECORD)
                        .body
                        .set_position(from.components());
                    self.entity_section_joined(lp, selected.id, from.components());
                }
                MoveWho::Entity(key) => {
                    self.edit_server(lp)
                        .set_position(ServerOccupant::Entity(key), from);
                }
            }
            if told.is_some() {
                self.tell_lift(lp, target, from.components(), from.y - to[1]);
            }
            if matches!(target, MoveWho::Player) {
                self.entity_section_joined(lp, selected.id, from.components());
            }
        }
        false
    }
}

/// One body `push_entities_up` lifted: where it was, where it went, and the teleport that told its client.
struct Lifted {
    from: Vec3,
    to: [f64; 3],
    told: Option<i32>,
    /// The acting player's queued-teleport count when it was lifted.
    queued: u64,
}

impl crate::game::ServerGame<'_> {
    /// `ServerPlayer.teleportRelative(0, dy, 0)` for a lifted guest, the guest whose turn it is too (its turn
    /// exit then finds the hub's teleport and sends none of its own): the id of the teleport sent.
    fn tell_lift(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: MoveWho,
        to: [f64; 3],
        dy: f64,
    ) -> Option<i32> {
        let conn = match target {
            MoveWho::Guest(conn) => conn,
            MoveWho::Player => self.server.players.actor_conn()?,
            MoveWho::Entity(_) => return None,
        };
        let host = self.server.lan.as_mut()?;
        let i = host.hub.guests.connection_index(conn)?;
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        host.hub.teleport_up(i, to, dy, &mut players);
        Some(host.hub.guests[i].teleport_counter)
    }

    /// How many teleports the acting player `target` names has had queued for its turn's end.
    fn acting_teleport_seq(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: MoveWho,
    ) -> u64 {
        match (target, lp.common.pl.player.as_ref()) {
            (MoveWho::Player, Some(p)) => p.teleport_seq,
            _ => 0,
        }
    }

    /// The id of the last teleport sent to the guest `target` names.
    fn lift_counter(&self, target: MoveWho) -> Option<i32> {
        let conn = match target {
            MoveWho::Guest(conn) => conn,
            MoveWho::Player => self.server.players.actor_conn()?,
            MoveWho::Entity(_) => return None,
        };
        Some(self.server.lan.as_ref()?.hub.guest(conn)?.teleport_counter)
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
use sunrise_gameplay_common::game::entity_sections::player::PlayerGameExt1 as _;

use sunrise_gameplay_common::game::move_gate::MoveGateGameExt1 as _;

use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;

use sunrise_gameplay_common::game::tables::GameItems as _;
