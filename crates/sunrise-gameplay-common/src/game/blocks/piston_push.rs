//! `PistonMovingBlockEntity.moveCollidedEntities` and `moveStuckEntities` for the entities the game moves itself: shared geometry, types and role-neutral helpers.
#[path = "piston_push/carrying.rs"]
pub mod carrying;
pub use super::move_gate::MoveWho;
use crate::game::collision_source::Mover;
use crate::game::native_entity_refs_common::{body_family, store_family};
use mod_api::EntityTypeKey;
pub use sunrise_core::geometry::{Aabb, Direction, Vec3, border::BorderGeometry};
use sunrise_core::position::BlockPos;
use sunrise_level::collisions::{EntityCollisions, SceneCollisions, no_collision_empty};
use sunrise_sim::store::base::BaseFlags;
use sunrise_sim::store::column::OccupantKey;
use sunrise_sim::store::entity_store::StoreView;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::move_gate::MoveGate;
use sunrise_world::{
    block_collision_scan::BlockCollisionWorld, collision_context::CollisionContext,
    entity_move::MoverType, level::data::PushReaction, level::pistons::MovingPiston,
    move_gate::MoveGate as ArmedGate, world_movement::EntityMovementWorld,
};

/// What one piston asks for this tick: where it is, its state, and the progress `moveCollidedEntities` runs at (before the tick stores it).
pub type Push = (BlockPos, MovingPiston, f32);

/// What one shulker box asks for this tick: where it is, its facing as a 3D data value, and the lid box it swept (`Shulker.getProgressDeltaAabb`).
pub type ShulkerPush = ([i32; 3], u8, [f64; 6]);

/// What an opening lid pushes with: `Entity.move`'s mover, and for a shulker's, whom it leaves out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lid {
    /// `ShulkerBoxBlockEntity.moveCollidedEntities` (`MoverType.SHULKER_BOX`).
    Box,
    /// `Shulker.onPeekAmountChange` of the shulker with this id (`MoverType.SHULKER`).
    Shulker(u32),
}

impl Lid {
    pub fn mover(self) -> MoverType {
        match self {
            Lid::Box => MoverType::ShulkerBox,
            Lid::Shulker(_) => MoverType::Shulker,
        }
    }
    pub fn shulker(self) -> Option<u32> {
        match self {
            Lid::Box => None,
            Lid::Shulker(id) => Some(id),
        }
    }

    /// Whether a shulker's lid leaves a body where it is: another shulker, a `noPhysics` body, or one sharing its root vehicle (`isPassengerOfSameVehicle`).
    pub fn spares(
        self,
        root: Option<u32>,
        target_is_shulker: bool,
        target_root: Option<u32>,
        no_physics: bool,
    ) -> bool {
        self.shulker().is_some()
            && (no_physics || target_is_shulker || root.is_some() && target_root == root)
    }
}

/// The first position of each moving piston in `block_ticks.moving_pistons` and in `World::moving_pistons`, taken before a tick's pushes.
#[derive(Default)]
pub struct PistonIndex {
    pub(in crate::game) ticked: sunrise_level::fast_hash::FxHashMap<BlockPos, usize>, // LOOKUP
    pub(in crate::game) drawn: sunrise_level::fast_hash::FxHashMap<[i32; 3], usize>,  // LOOKUP
}

/// `Entity.getStepHeight` of each body, read before the push.
pub struct StepHeights {
    pub player: f32,
    pub guests: std::collections::HashMap<u32, f32>,
}

/// One selected body; the key's generation, or the player's id, is what tells a stale pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushTarget {
    pub hint: MoveWho,
    pub id: u32,
}

/// What the push needs from one entity.
#[derive(Clone, Copy)]
pub struct Body {
    pub bounds: Aabb,
    pub position: Vec3,
    pub on_ground: bool,
    pub step_height: f32,
    pub piston_reaction: PushReaction,
    /// Standing on the piston's own block (`Entity.isSupportedBy`).
    pub supported: bool,
}

/// The per-kind answers a push asks of a stored entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PushFacts {
    pub step_height: f32,
    pub piston_reaction: PushReaction,
    pub supporting_block: Option<BlockPos>,
}

impl crate::game::CommonGame<'_> {
    /// Index the first position of each moving piston in `block_ticks` and `world`.
    pub fn build_piston_index(&self, lp: &crate::game::CommonTurn) -> PistonIndex {
        let mut index = PistonIndex::default();
        for (i, (p, _)) in lp.lv.block_ticks.moving_pistons.iter().enumerate() {
            index.ticked.entry(*p).or_insert(i);
        }
        for (i, (p, _)) in lp.lv.world.moving_pistons.iter().enumerate() {
            index.drawn.entry(*p).or_insert(i);
        }
        index
    }

    /// The collision view of the moving piston at `pos` takes the progress its tick gave it; one no longer moving keeps its entry until `sync_moving_pistons`.
    pub fn advance_piston_collision(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        pos: BlockPos,
        index: &PistonIndex,
    ) {
        let ticked = &lp.lv.block_ticks.moving_pistons;
        let found = index
            .ticked
            .get(&pos)
            .filter(|&&i| ticked.get(i).is_some_and(|(p, _)| *p == pos))
            .copied()
            .or_else(|| ticked.iter().position(|(p, _)| *p == pos)); // ORDER-FREE: Vec position, not the FxHashMap index
        let Some(state) = found.map(|i| ticked[i].1.shape_state()) else {
            return;
        };
        let at = [pos.x, pos.y, pos.z];
        let drawn = &mut lp.lv.world.moving_pistons;
        let slot = index
            .drawn
            .get(&at)
            .filter(|&&i| drawn.get(i).is_some_and(|(p, _)| *p == at))
            .copied()
            .or_else(|| drawn.iter().position(|(p, _)| *p == at)); // ORDER-FREE: Vec position, not the FxHashMap index
        if let Some(i) = slot {
            drawn[i].1 = state;
        }
    }

    /// Whether a body moves with `noPhysics`, which `Entity.move` follows with `setPos` the whole way.
    pub fn pushed_no_physics<O: OccupantKey>(
        &self,
        view: StoreView<'_, O>,
        target: MoveWho,
    ) -> bool {
        let MoveWho::Entity(key) = target else {
            return false;
        };
        view.base(key)
            .is_some_and(|base| base.flags.contains(BaseFlags::NO_PHYSICS))
    }

    /// What a move needs from a stored entity; none once it is gone.
    pub fn listed_body<O: OccupantKey>(
        &self,
        view: StoreView<'_, O>,
        bodies: &crate::game::resident_state::LevelBodies,
        key: EntityKey,
        pos: Option<BlockPos>,
    ) -> Option<Body> {
        let base = view.base(key).filter(|base| !base.is_removed())?;
        let bounds = view.bounds(key)?;
        let facts = push_facts(view, bodies, key)?;
        Some(Body {
            bounds,
            position: base.position(),
            on_ground: base.flags.contains(BaseFlags::ON_GROUND),
            step_height: facts.step_height,
            piston_reaction: facts.piston_reaction,
            supported: pos.is_some_and(|pos| facts.supporting_block == Some(pos)),
        })
    }

    /// `Entity.limitPistonMovement` for a stored entity: each axis may travel at most 0.51 blocks per game tick, shared across engine piston passes and mod `move_by` on both sides.
    pub fn limit_listed_piston(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        key: sunrise_sim::store::key::EntityKey,
        movement: Vec3,
    ) -> Option<Vec3> {
        let time = self.level_data.game_time;
        lp.lv
            .bodies
            .piston_movement_mut(key)
            .limit(movement, || Ok::<i64, ()>(time))
            .ok()
    }

    /// `AbstractArrow.move` with a mover other than the arrow itself: whether nothing is within 0.06 of the stuck arrow's `bounds`, which decides `shouldFall`.
    pub fn piston_release_clear(&self, lp: &crate::game::CommonTurn, bounds: Aabb) -> bool {
        let mut scene = SceneCollisions {
            world: &lp.lv.world,
            binding: self.collision,
            subject: None,
        };
        no_collision_empty(&mut scene, bounds)
    }
}

/// The step height, push reaction and supporting block of the pushable body `key` holds in its family's column; none for a family a piston never moves.
pub fn push_facts<O: OccupantKey>(
    view: StoreView<'_, O>,
    bodies: &crate::game::resident_state::LevelBodies,
    key: EntityKey,
) -> Option<PushFacts> {
    use crate::game::entity::Entity;
    let base = view.base(key)?;
    let family = body_family(bodies, key, base.kind)?;
    crate::level_body!(
        walked, get, bodies, family, key,
        mob = with(bodies.mobs.get(key).map(|row| PushFacts {
            step_height: crate::game::entity::mob_step_height(row),
            piston_reaction: crate::game::entity::MOB_PISTON_PUSH_REACTION,
            supporting_block: row.ground.supporting_block,
        })),
        row => PushFacts {
            step_height: Entity::get_step_height(row),
            piston_reaction: Entity::get_piston_push_reaction(row),
            supporting_block: Entity::ground_state(row, base).and_then(|ground| ground.supporting_block),
        }
    )
}

pub trait PistonPushGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Entity.move(mover, …)` for the local player in place, dispatched by role.
    fn move_local_player(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        mover: MoverType,
        movement: Vec3,
        auto_jump: bool,
    ) -> sunrise_game_data::Result<Option<Vec3>> {
        self.side_move_local_player(lp, mover, movement, auto_jump)
    }

    /// Push whatever this tick's moving pistons ran into, dispatched by role.
    fn push_piston_entities(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pushes: Vec<Push>,
    ) {
        self.side_push_piston_entities(lp, pushes);
    }

    /// `Entity.collide`'s `getEntityCollisions` for a body of `kind` and box `own` that a piston or a shulker lid pushes; boats and minecarts collide with none.
    fn pushed_entity_colliders(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        kind: EntityTypeKey,
        own: Aabb,
    ) -> Vec<Aabb> {
        if matches!(store_family(kind), Some(Family::Boat | Family::Cart)) {
            return Vec::new();
        }
        let mut boxes = self.entity_collisions(lp, Mover::Passive);
        boxes.retain(|b| *b != own);
        boxes
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> PistonPushGameExt1<'__sg> for G {}

/// The lid's push: the swept box in world space (`Shulker.getProgressDeltaAabb`) and the movement out along the facing, the box's own size plus 0.01 (`ShulkerBoxBlockEntity.moveCollidedEntities`).
pub fn shulker_lid(facing: u8, lid: [f64; 6]) -> (Vec3, Aabb) {
    let direction = Direction::ALL[usize::from(facing) % Direction::ALL.len()];
    let [x, y, z] = direction.normal();
    (
        Vec3::new(
            (lid[3] - lid[0] + 0.01) * f64::from(x),
            (lid[4] - lid[1] + 0.01) * f64::from(y),
            (lid[5] - lid[2] + 0.01) * f64::from(z),
        ),
        Aabb::new(
            Vec3::new(lid[0], lid[1], lid[2]),
            Vec3::new(lid[3], lid[4], lid[5]),
        ),
    )
}

/// The direction of a movement's first non-zero axis, the one `limitPistonMovement` keeps.
pub fn first_axis_direction(movement: Vec3) -> Option<Direction> {
    if movement.x != 0.0 {
        Some(if movement.x > 0.0 {
            Direction::East
        } else {
            Direction::West
        })
    } else if movement.y != 0.0 {
        Some(if movement.y > 0.0 {
            Direction::Up
        } else {
            Direction::Down
        })
    } else if movement.z != 0.0 {
        Some(if movement.z > 0.0 {
            Direction::South
        } else {
            Direction::North
        })
    } else {
        None
    }
}

/// `Entity.move(MoverType.PISTON, movement)` for a pushed body of id `mover`: the movement it makes, stopped by the world's blocks and the world border (`Entity.collectCollidersIgnoringWorldBorder`), recorded on the push's armed store gate.
pub fn pushed_movement<W>(
    gate: &mut MoveGate,
    mover: u32,
    blocks: W,
    border: &BorderGeometry,
    at: [f64; 2],
    before: Aabb,
    movement: Vec3,
    step_height: f32,
    on_ground: bool,
    context: Option<CollisionContext<'_>>,
    entities: &[Aabb],
) -> sunrise_game_data::Result<Vec3>
where
    W: BlockCollisionWorld<Error = std::io::Error> + EntityMovementWorld<Error = std::io::Error>,
{
    let context = context.unwrap_or_else(|| CollisionContext::position(before.min_position().y));
    let mut collisions = EntityCollisions::with_border(blocks, border, at);
    collisions.entities = entities;
    let mut armed = ArmedGate::new();
    armed.arm(mover, gate.cause(), gate.requested());
    let moved = sunrise_sim::move_gate::entities_resolve_with_context(
        &mut armed,
        &mut collisions,
        before,
        movement,
        step_height,
        on_ground,
        context,
    )?;
    gate.resolve(moved, Some(before.move_by(moved)));
    Ok(moved)
}

use crate::game::side_ops::blocks::BlocksSideGameExt as _;

use crate::game::collision_source::CollisionSourceGameExt1 as _;

#[cfg(test)]
pub mod tests {
    use super::*;
    use sunrise_level::collisions::EmptyCollisions;

    /// A border 10 wide around the origin: its wall's inner face is at x = 5.
    fn border() -> BorderGeometry {
        BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984).expect("a border")
    }

    fn armed(movement: Vec3) -> MoveGate {
        MoveGate::arm(MoverType::Piston, movement)
    }

    /// `Entity.collectCollidersIgnoringWorldBorder`: the border's walls stop a pushed body that is inside close to the border.
    #[test]
    fn a_pushed_body_stops_at_the_world_border() {
        let before = Aabb::new(Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.6, 1.8, 0.6));
        let border = border();
        let push = Vec3::new(0.51, 0.0, 0.0);
        let mut gate = armed(push);
        let moved = pushed_movement(
            &mut gate,
            1,
            EmptyCollisions,
            &border,
            [4.3, 0.3],
            before,
            push,
            0.0,
            false,
            None,
            &[],
        )
        .expect("the push resolves");
        assert!(
            (moved.x - 0.4).abs() < 1.0e-9,
            "the body was not stopped by the border: {moved:?}"
        );
        assert_eq!(gate.resolved(), moved);
    }

    /// Away from the border, the same push moves the whole way.
    #[test]
    fn a_pushed_body_moves_whole_away_from_the_border() {
        let before = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.6, 1.8, 0.6));
        let border = border();
        let push = Vec3::new(0.51, 0.0, 0.0);
        let mut gate = armed(push);
        let moved = pushed_movement(
            &mut gate,
            1,
            EmptyCollisions,
            &border,
            [0.3, 0.3],
            before,
            push,
            0.0,
            false,
            None,
            &[],
        )
        .expect("the push resolves");
        assert!(
            (moved.x - 0.51).abs() < 1.0e-9,
            "the body did not move the whole push: {moved:?}"
        );
        assert_eq!(gate.bounds(), Some(before.move_by(moved)));
    }

    const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

    /// A kind past the vanilla table, as a mod's entity type is.
    fn mod_kind() -> EntityTypeKey {
        mod_api::__private::parts_installation::entity_type_key(
            sunrise_sim::store::classes_generated::KIND_COUNT as u32,
        )
    }

    fn mob_type(kind: EntityTypeKey) -> std::sync::Arc<sunrise_sim::mobs::MobType> {
        use sunrise_sim::mobs::{Anim, Brain, Flags, MobType, Species};
        std::sync::Arc::new(MobType {
            id: "test:mob".into(),
            species: Species::Zombie,
            width: 0.6,
            height: 1.95,
            eye_height: 1.5,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.25,
            flying_speed: 0.0,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 120,
            flags: Flags::default(),
            brain: Brain::Passive,
            anim: Anim::Zombie,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Default::default(),
            tempt: Default::default(),
            passenger_attachments: Vec::new(),
            type_key: kind,
        })
    }

    /// A level's store and resident bodies, holding entities the way the client's replicas do.
    struct Level {
        store: sunrise_sim::store::entity_store::EntityStore<
            sunrise_sim::store::occupant::ClientOccupant,
        >,
        bodies: crate::game::resident_state::LevelBodies,
    }

    impl Level {
        fn new() -> Self {
            Self {
                store: sunrise_sim::store::entity_store::EntityStore::new(
                    sunrise_sim::store::level_lifetime::LevelLives::default()
                        .open(sunrise_core::LevelKey::OVERWORLD),
                ),
                bodies: Default::default(),
            }
        }

        fn admit(
            &mut self,
            id: u32,
            kind: EntityTypeKey,
            body: sunrise_sim::store::entity_store::FamilyBody,
        ) -> EntityKey {
            let base = sunrise_sim::store::base::EntityBase::new(
                mod_api::EntityId::new(id).expect("nonzero"),
                kind,
                [0, 0, 0, id as i32],
                AT,
                sunrise_sim::store::base::DEFAULT_MAX_AIR,
            );
            let bounds = Aabb::new(AT, AT.add_vector(Vec3::new(0.6, 1.8, 0.6)));
            let mut edit = self.store.edit();
            let key = edit
                .spawn_with_body(
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    bounds,
                    body,
                    true,
                )
                .expect("a fresh store has no clash");
            edit.commit();
            key
        }

        fn admit_mob(
            &mut self,
            id: u32,
            kind: EntityTypeKey,
            body: sunrise_sim::store::entity_store::FamilyBody,
        ) -> EntityKey {
            let key = self.admit(id, kind, body);
            let mob = sunrise_sim::mobs::Mob::remote_with_random(
                mob_type(kind),
                0.0,
                sunrise_sim::mobs::entity_random(id, AT),
            );
            self.bodies.mobs.insert(key, mob);
            key
        }

        fn admit_projectile(&mut self, id: u32, kind: EntityTypeKey) -> EntityKey {
            use sunrise_sim::projectiles::{Projectile, ProjectileKind};
            let body = sunrise_sim::store::entity_store::FamilyBody::for_entity(kind, false, true);
            let key = self.admit(id, kind, body);
            self.bodies
                .projectiles
                .insert(key, Projectile::new(ProjectileKind::Snowball, AT, None));
            key
        }
    }

    /// A remote player, a mod mob and a mod thrown projectile have no table row that names their body's family.
    #[test]
    fn body_family_follows_the_resident_body_before_the_kind_table() {
        use mod_api::__private::entity_types as vt;
        use sunrise_sim::store::entity_store::FamilyBody;
        let mut level = Level::new();
        let player = level.admit_mob(1, vt::PLAYER, FamilyBody::for_kind(vt::PLAYER));
        let modded = level.admit_mob(
            2,
            mod_kind(),
            FamilyBody::for_entity(mod_kind(), true, false),
        );
        let thrown = level.admit_projectile(3, mod_kind());
        assert_eq!(
            body_family(&level.bodies, player, vt::PLAYER),
            Some(Family::Mob)
        );
        assert_eq!(
            body_family(&level.bodies, modded, mod_kind()),
            Some(Family::Mob)
        );
        assert_eq!(
            body_family(&level.bodies, thrown, mod_kind()),
            Some(Family::Projectile)
        );
        let none = crate::game::resident_state::LevelBodies::default();
        assert_eq!(body_family(&none, player, vt::PLAYER), Some(Family::Other));
    }

    /// A piston pushes a remote player, a mod mob and a mod thrown projectile like any other body.
    #[test]
    fn push_facts_cover_remote_players_mod_mobs_and_mod_thrown_projectiles() {
        use mod_api::__private::entity_types as vt;
        use sunrise_sim::store::entity_store::FamilyBody;
        let mut level = Level::new();
        let player = level.admit_mob(1, vt::PLAYER, FamilyBody::for_kind(vt::PLAYER));
        let modded = level.admit_mob(
            2,
            mod_kind(),
            FamilyBody::for_entity(mod_kind(), true, false),
        );
        let thrown = level.admit_projectile(3, mod_kind());
        for key in [player, modded] {
            let facts =
                push_facts(level.store.view(), &level.bodies, key).expect("a mob body is pushed");
            assert_eq!(facts.step_height, 0.6);
            assert_eq!(facts.piston_reaction, PushReaction::PushPull);
            assert_eq!(facts.supporting_block, None);
        }
        assert!(push_facts(level.store.view(), &level.bodies, thrown).is_some());
    }
}
