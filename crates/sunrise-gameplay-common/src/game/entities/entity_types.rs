//! Static `Entity` trait for stored bodies in `LevelBodies` keyed by `EntityKey`.

use crate::game::{
    FallingBlock, boats_common::Boat, commands_common::Target, fireworks::Rocket,
    minecarts::Minecart, resident_state::LevelBodies, tnt_common::PrimedTnt,
};
use std::borrow::Cow;
use sunrise_core::geometry::{Aabb, Direction, Vec3};
use sunrise_core::position::BlockPos;
use sunrise_level::collisions::{PowderSnowSubject, SceneCollisions};
use sunrise_sim::entities::{ArmorStand, ExperienceOrb, ItemEntity};
use sunrise_sim::entity_rules::EntityRules;
use sunrise_sim::mobs::{Mob, MobEntityMut, Species};
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::entity_store::SyncBits;
use sunrise_sim::thrown_trident::ThrownTrident;
use sunrise_world::{
    block_collision_scan::CollisionScanError, collision_context::CollisionContext,
    ground_support::GroundState, level::data::PushReaction, piston_push,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThunderHit {
    Untouched,
    /// Burns, takes 5 damage, and the kinds with their own `thunderHit` change.
    Mob,
    /// `VehicleEntity.hurtServer`: 5 x 10 is over the 40 that destroys it.
    Vehicle,
    /// `ExperienceOrb.hurtServer`: 5 damage off 5 health.
    Orb,
    /// `ItemEntity.hurtServer`: burns up unless fire resistant.
    Item,
}

/// What a blast knows about itself, for the entities in its reach to answer.
#[derive(Clone, Copy)]
pub struct Blast {
    /// `VehicleEntity.ignoreExplosion`: a mob's blast, with mob griefing off.
    pub vehicles_ignore: bool,
    /// `ItemEntity.ignoreExplosion` (`shouldAffectBlocklikeEntities`).
    pub items_ignore: bool,
    /// The exploding mob, which `getEntities(source, box)` leaves out.
    pub spared: Option<u32>,
}

/// `EntityType.TRIDENT.getDimensions()`: width, height and eye height.
pub(in crate::game) const THROWN_TRIDENT_DIMENSIONS: [f32; 3] = [0.5, 0.5, 0.13];

pub trait Entity: EntityRules {
    /// Its box with its feet at `pos`.
    fn bounds_at(&self, pos: Vec3) -> Aabb;
    /// Its box where `base` stands.
    fn bounds(&self, base: &EntityBase) -> Aabb {
        self.bounds_at(base.position())
    }
    /// `Entity.xo`, `yo`, `zo`: where it stood when its tick began.
    fn previous_position(&self) -> Vec3;
    /// `Entity.yRotO` and `xRotO`: the yaw and pitch when its tick began; a kind with none of its own answers `base`'s.
    fn previous_rotation(&self, base: &EntityBase) -> [f32; 2];
    /// `Entity.resetFallDistance`: how far it has fallen is forgotten, so its next landing
    /// hurts it as a step does. Required, so a new kind states whether it keeps a fall distance.
    fn reset_fall_distance(&mut self);
    /// `Entity.getDimensions(getPose())` before `entity_size`, for a kind the server asks for
    /// at its size passes (`modding/entity_sizes.rs`), its pose standing; None for one asked
    /// another way (a mob, by `native_mob_sizes`) or not at all.
    fn vanilla_dimensions(&self) -> Option<[f32; 3]> {
        None
    }
    /// What `entity_size` last answered for it ([`Self::vanilla_dimensions`]).
    fn size_answer(&self) -> Option<sunrise_sim::pose::SizeAnswer> {
        None
    }
    /// Keep `answer`: its box takes it while it holds.
    fn set_size_answer(&mut self, _answer: sunrise_sim::pose::SizeAnswer) {}
    /// What a selector finds this entity as (`@e`), or `None` for one it cannot
    /// name yet. Required, so a new kind states which.
    fn selector_target(&self, base: &EntityBase) -> Option<Target>;
    /// The entity type id a native mod's join hook names (`minecraft:oak_boat`).
    fn native_type(&self) -> Cow<'_, str>;
    fn on_ground(&self, base: &EntityBase) -> bool {
        self.ground_state(base).is_some_and(|g| g.on_ground)
    }
    fn body_fall_distance(&self) -> f64 {
        0.0
    }
    /// Its retained ground and support, read where the kind keeps each part (a mob's flag is on `base`).
    fn ground_state(&self, _base: &EntityBase) -> Option<GroundState> {
        None
    }
    /// Keep `ground` where [`Self::ground_state`] reads it; kinds that keep none ignore it.
    fn set_ground_state(&mut self, _base: &mut EntityBase, _ground: GroundState) {}
    fn support_collision(
        &self,
        base: &EntityBase,
        _tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        (
            sunrise_sim::motion::BodyMotion::entity_context(base.id.get(), base.position()),
            Some(PowderSnowSubject {
                fall_distance: self.body_fall_distance(),
                ..Default::default()
            }),
        )
    }
    /// Update the live owner's retained support. None is `Entity.setOnGround`'s null movement.
    #[allow(clippy::too_many_arguments)]
    fn update_retained_ground(
        &mut self,
        base: &mut EntityBase,
        world: &sunrise_level::world::World,
        binding: &sunrise_world::block_collision::BlockCollisionRegistry<'_>,
        tags: &sunrise_items::items::EntityTypeTags,
        on_ground: bool,
        movement: Option<Vec3>,
    ) -> Result<bool, CollisionScanError<std::io::Error>> {
        let Some(mut ground) = self.ground_state(base) else {
            return Ok(false);
        };
        ground.on_ground = on_ground;
        let (context, subject) = self.support_collision(base, tags);
        let mut scene = SceneCollisions {
            world,
            binding,
            subject,
        };
        let scan = scene.update_ground_support(
            &mut ground,
            base.position(),
            self.bounds(base),
            movement,
            context,
        );
        // Entity.setOnGround writes the flag before checking support.
        self.set_ground_state(base, ground);
        scan.map(|()| true)
    }
    /// `Entity.maxUpStep`.
    fn get_step_height(&self) -> f32 {
        0.0
    }
    fn is_alive(&self) -> bool {
        true
    }
    /// `Entity.isRemoved`.
    fn is_removed(&self, base: &EntityBase) -> bool {
        base.is_removed()
    }
    /// `Entity.isPickable`: true for kinds a projectile or ray pick can strike.
    fn is_pickable(&self) -> bool {
        false
    }
    /// `Entity.canBeHitByProjectile`: alive and pickable.
    fn can_be_hit_by_projectile(&self) -> bool {
        self.is_alive() && self.is_pickable()
    }
    /// `instanceof LivingEntity`.
    fn is_living(&self) -> bool {
        false
    }
    /// `Entity.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        false
    }
    /// Whether it presses plates and tripwires: `getEntitiesOfClass` skips
    /// removed entities, and the block's predicate skips the ones above.
    fn triggers_blocks(&self, base: &EntityBase) -> bool {
        !self.is_removed(base) && !self.is_ignoring_block_triggers()
    }
    /// Whether `tick_blocks` sends the blocks in its box to `entityInside`
    /// (`applyEffectsFromBlocks`). A kind that function sweeps another way, or
    /// whose tick skips that step, says no.
    fn sweeps_blocks_inside(&self) -> bool {
        true
    }
    /// `Entity.thunderHit` for this kind.
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Untouched
    }
    /// The box a lightning strike tests against.
    fn thunder_bounds(&self, base: &EntityBase) -> Aabb {
        self.bounds(base)
    }
    /// `Entity.ignoreExplosion`: the blast neither hurts nor pushes it. Also
    /// answers for what `getEntities(source, box)` never lists: the exploding
    /// mob, and the dead.
    fn ignores_explosion(&self, _base: &EntityBase, _blast: &Blast) -> bool {
        false
    }
    /// Whether a burst of wind moves it: what `Entity.push` moves, unless the
    /// kind says otherwise.
    fn pushed_by_wind(&self) -> bool {
        self.pushed_by_explosion()
    }
    /// Whether `Entity.push` moves it. An arrow in the ground, a wind charge and
    /// an armour stand (`explosion_breaks_decorations` takes those) stay put.
    fn pushed_by_explosion(&self) -> bool {
        true
    }
    /// The box the blast casts its rays at: `getSeenPercent`.
    fn explosion_box(&self, base: &EntityBase) -> Aabb {
        self.bounds(base)
    }
    /// How far above its feet `pushFromExplosion` aims: `getEyeHeight`, which
    /// defaults to 0.85 of the box.
    fn explosion_eye_height(&self, base: &EntityBase) -> f64 {
        let b = self.explosion_box(base);
        f64::from((b.max_position().y - b.min_position().y) as f32 * 0.85f32)
    }
    /// Whether this kind can still be waiting for its tick when a projectile
    /// ticks, though it joined before it (orbs, falling blocks, primed TNT: they
    /// tick between the batches, `game/world/ordered_tick.rs`).
    fn ticks_after_projectiles(&self) -> bool {
        false
    }
    /// Whether a new member of this kind waits for its spawn packet before its first tick.
    fn waits_for_spawn_packet(&self) -> bool {
        false
    }
    /// `Entity.push` with the explosion's knockback, onto its `velocity`.
    fn push_from_explosion(&mut self, velocity: &mut Vec3, push: Vec3) {
        *velocity = velocity.add_vector(push);
    }
    /// `Entity.isSupportedBy`.
    fn is_supported_by(&self, base: &EntityBase, pos: BlockPos) -> bool {
        self.ground_state(base)
            .is_some_and(|g| g.supporting_block == Some(pos))
    }
    /// `Entity.getEyeY`, where `updateFluidHeightAndDoFluidPushing` reads the
    /// eye's fluid; the top of the box unless a kind sets it.
    fn fluid_eye_y(&self, base: &EntityBase) -> f64 {
        self.bounds(base).max_position().y
    }
    /// `Entity.updateFluidHeightAndDoFluidPushing`: its water and lava heights
    /// (`(0, 0)` for a kind that is not pushed by fluid), and the current of
    /// each fluid added to its velocity. One body for every kind.
    fn push_by_fluid(
        &mut self,
        base: &mut EntityBase,
        world: &sunrise_level::world::World,
        fluids: &sunrise_sim::motion::FluidResources,
        context: &sunrise_world::native_load_context::LoopContext,
    ) -> (f64, f64) {
        if !self.is_pushed_by_fluid() {
            return (0.0, 0.0);
        }
        let (bounds, at, eye) = (self.bounds(base), base.position(), self.fluid_eye_y(base));
        let (water, lava, _) = sunrise_sim::entities::update_entity_fluids(
            bounds,
            at,
            eye,
            &mut base.velocity,
            world,
            fluids,
            context,
        );
        (water, lava)
    }
    /// `BubbleColumnBlock.entityInside` through `applyEffectsFromBlocks`: a
    /// column lifts or drags every kind alike.
    fn push_by_bubble_column(
        &mut self,
        base: &mut EntityBase,
        world: &sunrise_level::world::World,
        registry: &sunrise_world::registry::BlockRegistry,
        facts: &sunrise_items::blocks::BlockFacts,
        collision: &sunrise_world::block_collision::BlockCollisionRegistry<'_>,
    ) -> bool {
        self.push_by_bubble_column_over(base, world, registry, facts, collision, |_| {})
    }
    /// [`Entity::push_by_bubble_column`], telling `surface` the position of
    /// each column block it lies in (for the bubbles at the top).
    fn push_by_bubble_column_over(
        &mut self,
        base: &mut EntityBase,
        world: &sunrise_level::world::World,
        registry: &sunrise_world::registry::BlockRegistry,
        facts: &sunrise_items::blocks::BlockFacts,
        collision: &sunrise_world::block_collision::BlockCollisionRegistry<'_>,
        surface: impl FnMut(BlockPos),
    ) -> bool {
        let bounds = self.bounds(base);
        sunrise_sim::motion::bubble_column_push_over(
            world,
            registry,
            facts,
            collision,
            bounds,
            &mut base.velocity,
            surface,
        )
    }
    /// `Entity.getPistonPushReaction`.
    fn get_piston_push_reaction(&self) -> PushReaction {
        PushReaction::PushPull
    }
    /// A boat or minecart: the kinds whose portal pass opens the tick, before
    /// they move (`AbstractMinecart.tick` handles its portal first).
    fn is_vehicle(&self) -> bool {
        false
    }
    /// `Entity.noPhysics` held by the body itself; the kinds that set it in their constructor keep it in `BaseFlags::NO_PHYSICS`.
    fn no_physics(&self) -> bool {
        false
    }
    /// Set the ground flag for a push, or for the carry pass's collider contact.
    /// Terrain support still comes from `Entity.checkSupportingBlock`; a collider
    /// is not `mainSupportingBlockPos`.
    fn set_piston_on_ground(&mut self, base: &mut EntityBase, on_ground: bool) {
        if let Some(mut ground) = self.ground_state(base) {
            ground.on_ground = on_ground;
            self.set_ground_state(base, ground);
        }
    }
    /// `Entity.setOnGround` from outside the entity's own move (`/tp`'s
    /// `TeleportCommand.performTeleport`); kinds that keep no ground flag ignore it.
    fn set_on_ground(&mut self, _on_ground: bool) {}
    /// `PistonMovingBlockEntity.causeBounce`: a slime block sets `velocity`
    /// along the movement axis.
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        *velocity = piston_push::bounce_velocity(movement, *velocity);
    }
}

/// The `entity_size` answer a kind keeps in its `size_answer` field, for its vanilla size `$vanilla`.
macro_rules! stored_size {
    ($vanilla:expr) => {
        fn vanilla_dimensions(&self) -> Option<[f32; 3]> {
            Some($vanilla(self))
        }
        fn size_answer(&self) -> Option<sunrise_sim::pose::SizeAnswer> {
            self.size_answer
        }
        fn set_size_answer(&mut self, answer: sunrise_sim::pose::SizeAnswer) {
            self.size_answer = Some(answer);
        }
    };
}
#[allow(unused_imports)]
pub(in crate::game) use stored_size;

/// The common retained support owned by moving bodies.
macro_rules! stored_ground {
    () => {
        stored_ground!(fall_distance);
    };
    (none) => {
        fn ground_state(
            &self,
            _base: &sunrise_sim::store::base::EntityBase,
        ) -> Option<sunrise_world::ground_support::GroundState> {
            Some(self.ground)
        }
        fn set_ground_state(
            &mut self,
            _base: &mut sunrise_sim::store::base::EntityBase,
            ground: sunrise_world::ground_support::GroundState,
        ) {
            self.ground = ground;
        }
    };
    ($fall_distance:ident) => {
        fn body_fall_distance(&self) -> f64 {
            self.$fall_distance
        }
        fn ground_state(
            &self,
            _base: &sunrise_sim::store::base::EntityBase,
        ) -> Option<sunrise_world::ground_support::GroundState> {
            Some(self.ground)
        }
        fn set_ground_state(
            &mut self,
            _base: &mut sunrise_sim::store::base::EntityBase,
            ground: sunrise_world::ground_support::GroundState,
        ) {
            self.ground = ground;
        }
    };
}
#[allow(unused_imports)]
pub(in crate::game) use stored_ground;

/// Apply the common non-damage `Entity` writes to the state the mover actually owns.
/// An absent field means this mover does not track that effect.
pub fn apply_contact_writes(
    writes: Vec<mod_api::EntityWrite>,
    velocity: &mut Vec3,
    mut fall_distance: Option<&mut f64>,
    mut stuck: Option<&mut Vec3>,
    mut fire_ticks: Option<&mut i32>,
) {
    use mod_api::EntityWrite;
    for write in writes {
        match write {
            EntityWrite::Push([x, y, z]) => *velocity = velocity.add_vector(Vec3::new(x, y, z)),
            EntityWrite::SetMovement([x, y, z]) => *velocity = Vec3::new(x, y, z),
            EntityWrite::StuckIn([x, y, z]) => {
                if let Some(stuck) = stuck.as_deref_mut() {
                    *stuck = Vec3::new(x, y, z);
                }
                if let Some(fall) = fall_distance.as_deref_mut() {
                    *fall = 0.0;
                }
            }
            EntityWrite::ResetFallDistance => {
                if let Some(fall) = fall_distance.as_deref_mut() {
                    *fall = 0.0;
                }
            }
            EntityWrite::SetFireTicks(ticks) => {
                if let Some(fire) = fire_ticks.as_deref_mut() {
                    *fire = ticks;
                }
            }
            EntityWrite::AddEffect { .. } | EntityWrite::Hurt { .. } => {}
        }
    }
}

#[path = "entity/projection.rs"]
pub mod projection;
#[allow(unused_imports)]
pub use projection::{
    DragonPartRef, EntityProjection, ProjectedBody, extents_aabb, knot_bounds,
    with_common_entity_projection,
};

/// `Entity.maxUpStep` of a mob, for readers that hold the row without its synced slots.
pub fn mob_step_height(m: &Mob) -> f32 {
    m.kind.step_height as f32
}

/// `Entity.getPistonPushReaction` of a mob: no mob kind overrides the default here.
pub const MOB_PISTON_PUSH_REACTION: PushReaction = PushReaction::PushPull;

impl Entity for MobEntityMut<'_> {
    fn body_fall_distance(&self) -> f64 {
        0.0
    }
    fn ground_state(&self, base: &EntityBase) -> Option<GroundState> {
        Some(self.mob.ground.with_flags(base.flags))
    }
    fn set_ground_state(&mut self, base: &mut EntityBase, ground: GroundState) {
        self.mob.ground = sunrise_sim::mobs::MobGround::store(ground, &mut base.flags);
    }

    fn previous_position(&self) -> Vec3 {
        self.mob.server_old().pos
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        let old = self.mob.server_old();
        [old.yaw, old.pitch]
    }

    fn reset_fall_distance(&mut self) {}
    fn support_collision(
        &self,
        base: &EntityBase,
        tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        let (context, subject) = Mob::support_collision(self.mob, base, Some(tags));
        (context, Some(subject))
    }
    /// `Entity.noPhysics` for mobs lives in `BaseFlags::NO_PHYSICS`.
    fn no_physics(&self) -> bool {
        false
    }
    fn native_type(&self) -> Cow<'_, str> {
        super::native_hooks::mob_kind(self.mob).into()
    }
    /// `PersistentEntitySectionManager.Callback.onRemove`: discard stops section enumeration at once.
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        (!base.is_removed() && self.mob.death_time == 0).then_some(Target::Mob(base.id.get()))
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        Mob::bounds_at(self.mob, pos)
    }
    fn get_step_height(&self) -> f32 {
        mob_step_height(self.mob)
    }
    fn is_alive(&self) -> bool {
        self.synced.alive()
    }
    fn is_removed(&self, base: &EntityBase) -> bool {
        base.is_removed()
    }
    fn is_pickable(&self) -> bool {
        !(&*self.mob.kind.id == "minecraft:player" && self.mob.extra.spectator)
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `Bat.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.mob.species() == Species::Bat
    }
    /// `Warden.ignoreExplosion`: while it digs or emerges.
    fn ignores_explosion(&self, base: &EntityBase, blast: &Blast) -> bool {
        !self.synced.alive()
            || blast.spared == Some(base.id.get())
            || (self.mob.species() == Species::Warden
                && sunrise_sim::mobs::warden::digging_or_emerging(self.mob))
    }
    /// `getEyeHeight` of the mob as it stands, not the adult kind's; the blast box is its real `bounds`.
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        self.mob.eye_height()
    }
    /// `Entity.push` adds the blast push; callers request `SyncBits::NEEDS` on the store row.
    fn push_from_explosion(&mut self, velocity: &mut Vec3, push: Vec3) {
        *velocity = velocity.add_vector(push);
    }
    fn get_piston_push_reaction(&self) -> PushReaction {
        MOB_PISTON_PUSH_REACTION
    }
    fn thunder_hit(&self) -> ThunderHit {
        if self.synced.alive() {
            ThunderHit::Mob
        } else {
            ThunderHit::Untouched
        }
    }
    /// The kind's own size, as the strike has always read it.
    fn thunder_bounds(&self, base: &EntityBase) -> Aabb {
        let (p, w) = (base.position(), self.mob.kind.width / 2.0);
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + self.mob.kind.height, p.z + w),
        )
    }
}

impl Entity for ItemEntity {
    stored_size!(|_: &Self| ItemEntity::DIMENSIONS);
    stored_ground!(none);
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, base: &EntityBase) -> [f32; 2] {
        [base.yaw, base.pitch]
    }
    fn support_collision(
        &self,
        base: &EntityBase,
        _tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        (
            self.collision_context(base.id.get(), base.position()),
            Some(PowderSnowSubject {
                fall_distance: base.fall_distance,
                ..Default::default()
            }),
        )
    }
    fn reset_fall_distance(&mut self) {
        // An item's fall distance lives on its base.
    }
    fn fluid_eye_y(&self, base: &EntityBase) -> f64 {
        ItemEntity::fluid_eye_y(self, base.position())
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:item".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Item(base.id.get()))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Item
    }
    fn ignores_explosion(&self, _base: &EntityBase, blast: &Blast) -> bool {
        blast.items_ignore
    }
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        Self::EYE_HEIGHT
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        ItemEntity::bounds_at(self, pos)
    }
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        ItemEntity::piston_slime_bounce(self, velocity, movement);
    }
}

impl Entity for ExperienceOrb {
    stored_size!(|_: &Self| ExperienceOrb::DIMENSIONS);
    stored_ground!(none);
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, base: &EntityBase) -> [f32; 2] {
        [base.yaw, base.pitch]
    }
    fn reset_fall_distance(&mut self) {
        // An orb keeps no fall distance here.
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:experience_orb".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Orb(base.id.get()))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Orb
    }
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        f64::from(0.5f32 * 0.85f32)
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        ExperienceOrb::bounds_at(self, pos)
    }
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        *velocity = piston_push::bounce_velocity(movement, *velocity);
        self.ground.on_ground = false;
        self.ground.clear_support();
    }
}

impl Entity for Boat {
    stored_size!(|_: &Self| Boat::DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        [self.previous_yaw, self.pitch]
    }
    fn reset_fall_distance(&mut self) {
        // A boat keeps no fall distance here.
    }
    fn native_type(&self) -> Cow<'_, str> {
        self.entity_type_name().into()
    }
    fn is_vehicle(&self) -> bool {
        true
    }
    /// `Boat.getEyeY`: the top of the 0.5625 box.
    fn fluid_eye_y(&self, base: &EntityBase) -> f64 {
        base.position().y + super::boats_common::HEIGHT
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Boat(base.id.get()))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, _base: &EntityBase, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    /// `EntityType.OAK_BOAT & co`: the full 0.5625.
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        0.5625
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        Boat::bounds_at(self, pos)
    }
    fn is_pickable(&self) -> bool {
        true
    }
}

impl Entity for Minecart {
    stored_size!(|_: &Self| Minecart::DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        [self.previous_yaw, self.previous_pitch]
    }
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn native_type(&self) -> Cow<'_, str> {
        self.kind.id().into()
    }
    fn is_vehicle(&self) -> bool {
        true
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Cart(base.id.get()))
    }
    fn thunder_hit(&self) -> ThunderHit {
        ThunderHit::Vehicle
    }
    fn ignores_explosion(&self, _base: &EntityBase, blast: &Blast) -> bool {
        blast.vehicles_ignore
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        Minecart::bounds_at(self, pos)
    }
    fn is_pickable(&self) -> bool {
        true
    }
    /// `tick_blocks` sweeps minecarts along with the players.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

/// Width and height `EntityType.ARMOR_STAND` gives a stand.
pub fn armor_stand_size(stand: &ArmorStand) -> (f64, f64) {
    if stand.marker {
        (0.0, 0.0)
    } else if stand.small {
        (0.25, f64::from(0.9875f32))
    } else {
        (0.5, f64::from(1.975f32))
    }
}

impl Entity for ArmorStand {
    stored_size!(ArmorStand::default_dimensions);
    stored_ground!(none);
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        [self.previous_yaw, self.previous_pitch]
    }
    fn support_collision(
        &self,
        base: &EntityBase,
        _tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        let (context, subject) =
            ArmorStand::support_collision(self, base.id.get(), base.position(), base.fall_distance);
        (context, Some(subject))
    }
    fn reset_fall_distance(&mut self) {
        // A stand's fall distance lives on its base.
    }
    /// `LivingEntity.isAlive`: health above 0 (removal is the level's).
    fn is_alive(&self) -> bool {
        self.health > 0.0
    }
    fn is_pickable(&self) -> bool {
        !self.marker
    }
    fn fluid_eye_y(&self, base: &EntityBase) -> f64 {
        ArmorStand::fluid_eye_y(self, base.position())
    }
    fn native_type(&self) -> Cow<'_, str> {
        super::armor_stands_common::TYPE_ID.into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Stand(base.id.get()))
    }
    /// `ArmorStand.ignoreExplosion`: a visible stand feels only a burst that
    /// affects block-like entities (`items_ignore` is that flag, negated).
    fn ignores_explosion(&self, _base: &EntityBase, blast: &Blast) -> bool {
        self.invisible || blast.items_ignore
    }
    /// `EntityType.ARMOR_STAND`'s size, halved when small; a marker has none.
    fn explosion_box(&self, base: &EntityBase) -> Aabb {
        let (w, h) = armor_stand_size(self);
        let half = w / 2.0;
        let p = base.position();
        Aabb::new(
            Vec3::new(p.x - half, p.y, p.z - half),
            Vec3::new(p.x + half, p.y + h, p.z + half),
        )
    }
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        if self.marker {
            0.0
        } else if self.small {
            f64::from(0.9875f32)
        } else {
            f64::from(1.7775f32)
        }
    }
    /// A burst of wind pushes a stand that a blast only breaks.
    fn pushed_by_wind(&self) -> bool {
        true
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        ArmorStand::bounds_at(self, pos)
    }
    fn is_living(&self) -> bool {
        true
    }
    /// `ArmorStand.isIgnoringBlockTriggers`.
    fn is_ignoring_block_triggers(&self) -> bool {
        self.marker
    }
    /// A NoGravity stand is not swept for the blocks it stands in (plates,
    /// fire): measured beside the real server, it never presses a plate nor
    /// catches fire, and does again once `NoGravity` is cleared.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.no_gravity
    }
    fn pushed_by_explosion(&self) -> bool {
        false
    }
    /// `Entity.noPhysics`: `Marker` or `NoGravity` unless a mod wrote it, recomputed on load.
    fn no_physics(&self) -> bool {
        self.no_physics.unwrap_or(self.marker || self.no_gravity)
    }
    /// `ArmorStand.getPistonPushReaction`: a marker is ignored.
    fn get_piston_push_reaction(&self) -> PushReaction {
        if self.marker {
            PushReaction::IgnoreEntity
        } else {
            PushReaction::PushPull
        }
    }
}

impl Entity for PrimedTnt {
    stored_size!(|_: &Self| PrimedTnt::DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        self.rotation
    }
    fn support_collision(
        &self,
        base: &EntityBase,
        _tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        (
            PrimedTnt::collision_context(base.id.get(), base.position()),
            Some(self.powder_snow_subject()),
        )
    }
    fn reset_fall_distance(&mut self) {
        // Primed TNT keeps no fall distance here.
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:tnt".into()
    }
    /// `EntityTypes.TNT`'s explicit `eyeHeight(0.15F)`. Nothing vanilla reads
    /// for TNT depends on it (only `isEyeInFluid` does), but it is the type's.
    fn fluid_eye_y(&self, base: &EntityBase) -> f64 {
        base.position().y + f64::from(0.15_f32)
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Tnt(base.id.get()))
    }
    /// Pushed from its position, not its eyes.
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        0.0
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        PrimedTnt::bounds_at(self, pos)
    }
    fn is_pickable(&self) -> bool {
        true
    }
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        *velocity = piston_push::bounce_velocity(movement, *velocity);
        // Leave the ground so the next tick does not apply the on-ground
        // Y * -0.5 friction that cancels the launch.
        self.ground.on_ground = false;
        self.ground.clear_support();
    }
}

impl Entity for FallingBlock {
    stored_size!(|_: &Self| FallingBlock::DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        self.rotation
    }
    fn support_collision(
        &self,
        base: &EntityBase,
        _tags: &sunrise_items::items::EntityTypeTags,
    ) -> (CollisionContext<'_>, Option<PowderSnowSubject<'_>>) {
        (
            sunrise_sim::motion::BodyMotion::entity_context(base.id.get(), base.position()),
            Some(PowderSnowSubject {
                fall_distance: self.fall_distance,
                falling_block: true,
                ..Default::default()
            }),
        )
    }
    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }
    fn ticks_after_projectiles(&self) -> bool {
        true
    }
    fn waits_for_spawn_packet(&self) -> bool {
        true
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:falling_block".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Falling(base.id.get()))
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        FallingBlock::bounds_at(self, pos)
    }
    fn is_pickable(&self) -> bool {
        true
    }
}

impl Entity for Projectile {
    stored_size!(|p: &Self| p.kind.dimensions());
    stored_ground!(none);
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        [self.previous_yaw, self.previous_pitch]
    }
    fn body_fall_distance(&self) -> f64 {
        self.arrow
            .as_ref()
            .map_or(self.fall_distance, |arrow| arrow.fall_distance)
    }
    fn reset_fall_distance(&mut self) {
        if let Some(arrow) = self.arrow.as_deref_mut() {
            arrow.fall_distance = 0.0;
        }
    }
    /// `Entity.move(MoverType.PISTON)` ends in `setOnGroundWithMovement`.
    fn set_piston_on_ground(&mut self, _base: &mut EntityBase, on_ground: bool) {
        self.ground.on_ground = on_ground;
    }
    fn set_on_ground(&mut self, on_ground: bool) {
        self.ground.on_ground = on_ground;
    }
    fn native_type(&self) -> Cow<'_, str> {
        self.entity_type().into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        use sunrise_sim::projectiles::ProjectileKind as K;
        // The kinds /data can write (entity_nbt).
        let selectable = self.is_arrow()
            || sunrise_sim::entity_nbt::saved_with_chunk(self)
            || matches!(
                self.kind,
                K::LargeFireball { .. }
                    | K::SmallFireball
                    | K::DragonFireball
                    | K::WindCharge
                    | K::BreezeWindCharge
            );
        selectable.then_some(Target::Projectile(base.id.get()))
    }
    /// `AbstractArrow.push` does nothing in the ground; a wind charge's motion
    /// stays 0.
    fn pushed_by_explosion(&self) -> bool {
        !self.stuck && !self.kind.ignores_blast()
    }
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        self.kind.eye_height()
    }
    fn push_from_explosion(&mut self, velocity: &mut Vec3, push: Vec3) {
        *velocity = velocity.add_vector(push);
        self.request_sync(SyncBits::NEEDS);
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        Projectile::bounds_at(self, pos)
    }
    /// An arrow's `AbstractArrow.noPhysics`; a shulker bullet's lives in `BaseFlags::NO_PHYSICS`.
    fn no_physics(&self) -> bool {
        self.arrow.as_ref().is_some_and(|a| a.no_physics)
    }
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        Projectile::piston_slime_bounce(self, velocity, movement);
    }
    // `Projectile.isPickable` reads the level's bound `#minecraft:redirectable_projectile`,
    // which this trait cannot see: it is `HeldItemsGameExt1::projectile_is_pickable`.
}

impl Entity for Rocket {
    stored_size!(|_: &Self| Rocket::DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        self.previous_rotation
    }
    fn reset_fall_distance(&mut self) {
        // A firework rocket keeps no fall distance here.
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:firework_rocket".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Rocket(base.id.get()))
    }
    /// 0.25 wide, so 0.2125 to the eyes.
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        0.2125
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        self.bounds_of(pos)
    }
    /// `FireworkRocketEntity.tick`: boosting a player skips the step.
    fn sweeps_blocks_inside(&self) -> bool {
        !self.attached
    }
}

impl EntityRules for crate::game::end_state::EyeOfEnder {}

impl Entity for crate::game::end_state::EyeOfEnder {
    fn previous_position(&self) -> Vec3 {
        Vec3::ZERO
    }
    fn previous_rotation(&self, base: &EntityBase) -> [f32; 2] {
        [base.yaw, base.pitch]
    }
    fn reset_fall_distance(&mut self) {}
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:eye_of_ender".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Eye(base.id.get()))
    }
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        0.2125
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        let half = 0.125;
        Aabb::new(
            Vec3::new(pos.x - half, pos.y, pos.z - half),
            Vec3::new(pos.x + half, pos.y + 0.25, pos.z + half),
        )
    }
}

impl Entity for ThrownTrident {
    stored_size!(|_: &Self| THROWN_TRIDENT_DIMENSIONS);
    stored_ground!();
    fn previous_position(&self) -> Vec3 {
        self.previous
    }
    fn previous_rotation(&self, _base: &EntityBase) -> [f32; 2] {
        [self.previous_yaw, self.previous_pitch]
    }
    fn reset_fall_distance(&mut self) {
        // A thrown trident keeps no fall distance here.
    }
    fn set_on_ground(&mut self, on_ground: bool) {
        self.ground.on_ground = on_ground;
    }
    fn native_type(&self) -> Cow<'_, str> {
        "minecraft:trident".into()
    }
    fn selector_target(&self, base: &EntityBase) -> Option<Target> {
        Some(Target::Trident(base.id.get()))
    }
    /// Like any arrow (`AbstractArrow.push`) not pushed while in the ground.
    fn pushed_by_explosion(&self) -> bool {
        !self.in_ground
    }
    /// `EntityType.TRIDENT`: eyes at 0.13.
    fn explosion_eye_height(&self, _base: &EntityBase) -> f64 {
        f64::from(0.13_f32)
    }
    fn bounds_at(&self, pos: Vec3) -> Aabb {
        ThrownTrident::bounds_at(self, pos)
    }
    /// `AbstractArrow.noPhysics`, set once a loyal trident turns back.
    fn no_physics(&self) -> bool {
        self.no_physics
    }
    fn piston_slime_bounce(&mut self, velocity: &mut Vec3, movement: Direction) {
        ThrownTrident::piston_slime_bounce(self, velocity, movement);
    }
    /// `GameLevel::tick_blocks` sweeps tridents itself.
    fn sweeps_blocks_inside(&self) -> bool {
        false
    }
}

impl LevelBodies {
    /// Non-player, non-mob boxes with `Entity.blocksBuilding`, after the caller's minecart boxes.
    pub fn non_mob_building_blocker_boxes<'w, O: sunrise_sim::store::column::OccupantKey>(
        &'w self,
        store: &'w sunrise_sim::store::entity_store::EntityStore<O>,
        carts: impl Iterator<Item = Aabb> + 'w,
    ) -> impl Iterator<Item = Aabb> + 'w {
        let boxed = move |key| store.bounds(key);
        carts
            .chain(
                self.armor_stands
                    .iter()
                    .filter(|(_, s)| !s.marker)
                    .filter_map(move |(key, _)| boxed(key)),
            )
            .chain(self.boats.iter().filter_map(move |(key, _)| boxed(key)))
            .chain(self.crystals.iter().filter_map(move |(key, _)| boxed(key)))
            .chain(self.tnts.iter().filter_map(move |(key, _)| boxed(key)))
            .chain(
                self.falling
                    .iter()
                    .filter(|(_, f)| f.blocks_building)
                    .filter_map(move |(key, _)| boxed(key)),
            )
    }
}
