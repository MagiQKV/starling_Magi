//! `ThrownTrident`: the thrown trident's state, its NBT and the flight rules that need no level.
use crate::entities::arrows::Pickup;
use crate::store::entity_store::SyncBits;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use sunrise_items::items::ItemStack;

#[derive(Clone, Debug)]
pub struct ThrownTrident {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub stack: ItemStack,
    pub previous: Vec3,
    pub sync_delta: SyncBits,
    pub yaw: f32,
    pub pitch: f32,
    /// `Entity.yRotO` and `xRotO`: the yaw and pitch when its tick began (`setOldPosAndRot`).
    pub previous_yaw: f32,
    pub previous_pitch: f32,
    pub in_ground: bool,
    /// `AbstractArrow.inGroundTime`: the ticks it has been stuck, from 0 on
    /// load; past 4, Loyalty calls the trident back.
    pub in_ground_time: i32,
    /// `AbstractArrow.life`, the saved despawn count: kept apart from
    /// `in_ground_time`, as loaded (negative too).
    pub life: i32,
    /// `AbstractArrow.shakeTime`: seven ticks after sticking, no pickup.
    pub shake: i32,
    pub dealt_damage: bool,
    /// `AbstractArrow.isCritArrow` (`ID_FLAGS` bit 1), loaded from `crit` NBT and cleared on block hit.
    pub critical: bool,
    pub loyalty: u32,
    pub no_physics: bool,
    pub returning: u32,
    pub pickup: Pickup,
    pub left_owner: bool,
    pub has_been_shot: bool,
    /// `Projectile.owner`'s `EntityReference`, kept while the owner is away: what its save writes as `Owner`.
    pub owner_ref: Option<crate::store::owner::EntityOwner>,
    /// `Entity.isNoGravity`: `AbstractArrow.applyGravity` then skips the pull.
    pub no_gravity: bool,
    /// `Entity.onGround`: moved by `setPos`, it keeps the one it was loaded with.
    pub ground: sunrise_world::ground_support::GroundState,
    /// `Entity.remainingFireTicks`, not the synchronized on-fire flag.
    pub fire_ticks: i32,
    /// `Entity.fallDistance`: kept as loaded; water resets it.
    pub fall_distance: f64,
    /// `AbstractArrow.soundEvent`: the trident's own until it first hits a block.
    pub sound_event: String,
    /// Water membership from the preceding `baseTick` (not updated while stuck).
    pub was_touching_water: bool,
    /// `AbstractArrow.lastState`: the block it stuck in; not saved.
    pub last_state: Option<sunrise_world::registry::BlockStateId>,
    /// `Projectile.lastDeflectedBy`: the breeze that already turned this trident.
    pub deflected_by: Option<u32>,
    /// `Entity.tickCount`: `ProjectileUtil.computeMargin` grows with it.
    pub age: u32,
    /// The entity id a server sent as its owner (the one Loyalty returns it to).
    pub owner: u32,
    /// The guest that threw it (`Projectile.getOwner`); `None` for the host.
    pub guest: Option<u32>,
    /// What `entity_size` answered at its last size refresh (`EntityEvent.Size`): its box takes
    /// the answer while it holds for its vanilla size.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
impl ThrownTrident {
    /// `Entity.makeBoundingBox(at)`: its type's 0.5 square box on `pos`.
    pub fn bounds_at(&self, pos: Vec3) -> Aabb {
        let vanilla = Aabb::new(
            pos.add_vector(Vec3::new(-HALF, 0.0, -HALF)),
            pos.add_vector(Vec3::new(HALF, 0.5, HALF)),
        );
        crate::pose::SizeAnswer::sized_box(self.size_answer, Self::DIMENSIONS, pos, vanilla)
    }
    /// `EntityType.TRIDENT.getDimensions()`: width, height and eye height.
    pub const DIMENSIONS: [f32; 3] = [0.5, 0.5, 0.13];
    pub fn sync_delta(&self) -> SyncBits {
        self.sync_delta
    }
    pub fn request_sync(&mut self, bits: SyncBits) {
        self.sync_delta.insert(bits);
    }
    pub fn take_sync_delta(&mut self) -> SyncBits {
        std::mem::replace(&mut self.sync_delta, SyncBits::EMPTY)
    }
    /// `Projectile.owner`'s UUID as its save writes it.
    pub fn owner_uuid(&self) -> Option<[i32; 4]> {
        self.owner_ref
            .map(|owner| crate::store::base::u128_to_uuid(owner.uuid()))
    }
    /// `Projectile.setOwner` by UUID; `None` clears the reference.
    pub fn set_owner_uuid(&mut self, uuid: Option<[i32; 4]>) {
        self.owner_ref = uuid
            .map(|u| crate::store::owner::EntityOwner::new(crate::store::base::uuid_to_u128(u)));
    }
    /// A trident loaded from its NBT (`AbstractArrow.readAdditionalSaveData`); the body's `EntityBase` takes the position and motion.
    pub fn from_nbt(
        n: crate::entity_nbt::TridentNbt,
        tag: &sunrise_core::nbt::Tag,
        registry: &sunrise_world::registry::BlockRegistry,
    ) -> Self {
        let mut t = Self::remote(n.position, n.yaw, n.pitch);
        t.load_nbt(n, tag, registry);
        t
    }
    /// `ThrownTrident.readAdditionalSaveData` on a new or resident entity; the caller sets position and motion on the base.
    pub fn load_nbt(
        &mut self,
        n: crate::entity_nbt::TridentNbt,
        tag: &sunrise_core::nbt::Tag,
        registry: &sunrise_world::registry::BlockRegistry,
    ) {
        // `inBlockState` (`BlockState.CODEC`) is `lastState`; absent or
        // unreadable reads as null.
        self.last_state = tag
            .get("inBlockState")
            .and_then(|s| crate::entity_nbt::state_from_nbt(registry, s));
        self.previous = n.position;
        self.yaw = n.yaw;
        self.pitch = n.pitch;
        // Entity.load ends with setOldPosAndRot.
        self.previous_yaw = n.yaw;
        self.previous_pitch = n.pitch;
        // The server resolves Loyalty against its current enchantment table after this read.
        self.loyalty = 0;
        self.stack = n.item;
        self.in_ground = n.in_ground;
        self.life = n.life;
        self.in_ground_time = 0;
        self.shake = n.shake;
        self.dealt_damage = n.dealt_damage;
        self.critical = n.critical;
        self.pickup = n.pickup;
        self.left_owner = n.left_owner;
        self.has_been_shot = n.has_been_shot;
        self.set_owner_uuid(n.owner);
        self.guest = None;
        self.no_gravity = n.no_gravity;
        self.ground.on_ground = n.on_ground;
        self.fire_ticks = n.fire_ticks;
        self.fall_distance = n.fall_distance;
        self.sound_event = n.sound_event;
    }
    /// `AbstractArrow.addAdditionalSaveData` + `DealtDamage`.
    pub fn to_nbt(
        &self,
        uuid: [i32; 4],
        pose: (Vec3, Vec3),
        registry: &sunrise_world::registry::BlockRegistry,
        raw: Option<&sunrise_core::nbt::Tag>,
        items: &sunrise_items::items::Items,
    ) -> sunrise_core::nbt::Tag {
        let mut tag = crate::entity_nbt::trident_to_nbt(
            &crate::entity_nbt::TridentSave {
                position: pose.0,
                motion: pose.1,
                yaw: self.yaw,
                pitch: self.pitch,
                in_ground: self.in_ground,
                life: self.life,
                shake: self.shake,
                dealt_damage: self.dealt_damage,
                critical: self.critical,
                pickup: self.pickup,
                left_owner: self.left_owner,
                has_been_shot: self.has_been_shot,
                owner: self.owner_uuid(),
                no_gravity: self.no_gravity,
                on_ground: self.ground.on_ground,
                fire_ticks: self.fire_ticks,
                fall_distance: self.fall_distance,
                sound_event: &self.sound_event,
                item: &self.stack,
            },
            uuid,
            raw,
            items,
        );
        // `AbstractArrow.addAdditionalSaveData`: `storeNullable("inBlockState")`,
        // never a stale value from the loaded compound.
        if let sunrise_core::nbt::Tag::Compound(map) = &mut tag {
            map.remove(&"inBlockState".into());
            if let Some(state) = self.last_state {
                map.insert(
                    "inBlockState".into(),
                    crate::entity_nbt::state_to_nbt(registry, state),
                );
            }
        }
        tag
    }
    /// A trident a server sent (`handleAddEntity`): placed and moved by it; `position` seeds `previous`.
    pub fn remote(position: Vec3, yaw: f32, pitch: f32) -> Self {
        Self {
            size_answer: None,
            attachment_lifetime: Default::default(),
            stack: ItemStack::new("minecraft:trident", 1),
            previous: position,
            sync_delta: SyncBits::EMPTY,
            yaw,
            pitch,
            previous_yaw: yaw,
            previous_pitch: pitch,
            in_ground: false,
            in_ground_time: 0,
            life: 0,
            shake: 0,
            dealt_damage: false,
            critical: false,
            loyalty: 0,
            no_physics: false,
            returning: 0,
            pickup: Pickup::Disallowed,
            left_owner: false,
            has_been_shot: false,
            owner_ref: None,
            no_gravity: false,
            ground: Default::default(),
            fire_ticks: 0,
            fall_distance: 0.0,
            sound_event: crate::entity_nbt::TRIDENT_HIT_GROUND.to_owned(),
            was_touching_water: false,
            age: 0,
            owner: 0,
            guest: None,
            deflected_by: None,
            last_state: None,
        }
    }
    /// `Entity.noPhysics`, with the synced flag a client reads
    /// (`AbstractArrow`'s entity-data flags, bit 1): the tracker sends them
    /// again on the next tick.
    pub fn set_no_physics(&mut self, no_physics: bool) {
        self.no_physics = no_physics;
        self.sync_delta.insert(SyncBits::NEEDS);
    }
    /// `Entity.move(PISTON)`: the position only; `release_after_piston` follows (`AbstractArrow.move`).
    pub fn move_by_piston(&mut self, pos: &mut Vec3, movement: Vec3) {
        *pos = pos.add_vector(movement);
        self.sync_delta.insert(SyncBits::NEEDS);
    }
    pub fn piston_release_bounds(&self, pos: Vec3) -> Option<Aabb> {
        if !self.in_ground || self.no_physics {
            return None;
        }
        Some(Aabb::new(pos, pos).inflate(Vec3::new(0.06, 0.06, 0.06)))
    }
    pub fn release_after_piston(
        &mut self,
        vel: &mut Vec3,
        random: &mut impl RandomSource,
        no_block_collision: bool,
    ) {
        if self.in_ground && !self.no_physics && no_block_collision {
            self.start_falling(vel, random);
        }
    }
    /// A slime block's bounce: the velocity only; the piston's move after it releases a stuck trident.
    pub fn piston_slime_bounce(
        &mut self,
        vel: &mut Vec3,
        movement: sunrise_core::geometry::Direction,
    ) {
        *vel = sunrise_world::piston_push::bounce_velocity(movement, *vel);
        self.sync_delta.insert(SyncBits::NEEDS);
    }
    /// `AbstractArrow.onHitBlock`: plays `getHitGroundSoundEvent()`, then
    /// `setSoundEvent(SoundEvents.ARROW_HIT)` for every later hit and the save.
    pub fn hit_ground_sound(&mut self) -> String {
        std::mem::replace(
            &mut self.sound_event,
            "minecraft:entity.arrow.hit".to_owned(),
        )
    }
    /// `AbstractArrow.tick` in flight: the rotation turns a fifth toward `m`, facing back without physics.
    pub fn turn_towards_movement(&mut self, m: Vec3) {
        use sunrise_core::geometry::trig::atan2_degrees;
        let y_rot = if self.no_physics {
            atan2_degrees(-m.x, -m.z)
        } else {
            atan2_degrees(m.x, m.z)
        };
        let x_rot = atan2_degrees(m.y, m.horizontal_distance());
        self.pitch = crate::entities::arrows::lerp_rotation(self.pitch, x_rot);
        self.yaw = crate::entities::arrows::lerp_rotation(self.yaw, y_rot);
    }
    /// `Projectile.shoot`: normalized direction plus triangular noise, times speed, then faces along it.
    pub fn shoot(
        &mut self,
        vel: &mut Vec3,
        random: &mut impl RandomSource,
        dir: [f64; 3],
        speed: f32,
        uncertainty: f32,
    ) {
        use sunrise_core::geometry::trig::atan2_degrees;
        let dir = Vec3::new(dir[0], dir[1], dir[2]).normalize();
        let spread = 0.017_227_5 * f64::from(uncertainty);
        let speed = f64::from(speed);
        *vel = Vec3::new(
            (dir.x + random.triangle(0.0, spread)) * speed,
            (dir.y + random.triangle(0.0, spread)) * speed,
            (dir.z + random.triangle(0.0, spread)) * speed,
        );
        self.yaw = atan2_degrees(vel.x, vel.z);
        self.pitch = atan2_degrees(vel.y, vel.horizontal_distance());
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
        self.sync_delta.insert(SyncBits::NEEDS);
    }
    /// `AbstractArrow.shouldFall`: stuck, and nothing solid within 0.06 of it.
    pub fn should_fall(
        &self,
        at: Vec3,
        scene: &crate::entities::arrows::ArrowScene<'_, '_>,
    ) -> bool {
        self.in_ground
            && scene.no_block_collision(Aabb::new(at, at).inflate(Vec3::new(0.06, 0.06, 0.06)))
    }
    /// `ThrownTrident.tickDespawn`: a Loyalty trident that can be picked up never
    /// counts; any other adds one to `life` (`AbstractArrow.tickDespawn`) and
    /// is discarded at 1200. True when it is discarded.
    pub fn tick_despawn(&mut self) -> bool {
        if self.loyalty > 0 && self.pickup == Pickup::Allowed {
            return false;
        }
        self.life += 1;
        self.life >= 1200
    }
    /// `AbstractArrow.startFalling`: unstick, scaling the velocity by three `nextFloat() * 0.2F` draws.
    pub fn start_falling(&mut self, vel: &mut Vec3, random: &mut impl RandomSource) {
        self.in_ground = false;
        *vel = crate::projectiles::start_falling_velocity(*vel, random);
        self.life = 0;
        self.in_ground_time = 0;
        self.sync_delta.insert(SyncBits::NEEDS);
    }
    /// `AbstractArrow.tick`'s opening: the shake counts down, and a trident stuck for over 4 ticks has dealt its damage.
    pub fn tick_timers(&mut self) {
        self.shake -= i32::from(self.shake > 0);
        if self.in_ground_time > 4 {
            self.dealt_damage = true;
        }
    }
    /// `ThrownTrident.tick`'s Loyalty return towards `owner_eye`: true on a tick that pulled it, which leaves it without physics.
    pub fn loyalty_return(
        &mut self,
        pos: &mut Vec3,
        vel: &mut Vec3,
        owner_eye: Option<Vec3>,
    ) -> bool {
        let Some(eye) =
            owner_eye.filter(|_| self.loyalty > 0 && (self.dealt_damage || self.no_physics))
        else {
            return false;
        };
        self.no_physics = true;
        self.in_ground = false;
        self.loyalty_pull(pos, vel, eye);
        true
    }
    /// `AbstractArrow.tick` for a trident with no physics: it turns along its motion, moves without a clip, then drags.
    pub fn fly_without_physics(&mut self, pos: &mut Vec3, vel: &mut Vec3) {
        self.in_ground_time = 0;
        self.turn_towards_movement(*vel);
        *pos = pos.add_vector(*vel);
        self.finish_flight_motion(vel);
    }
    /// `AbstractArrow.onHitBlock` for a trident whose clip met a block at `at` along `flight`: backed off, stopped, stuck and shaking.
    pub fn stick_in_block(&mut self, pos: &mut Vec3, vel: &mut Vec3, at: Vec3, flight: Vec3) {
        *pos = crate::entities::arrows::back_off(at, flight);
        *vel = Vec3::ZERO;
        self.in_ground = true;
        self.shake = 7;
    }
    /// The end of a flight tick: the 0.99 drag (air and `getWaterInertia` alike), then gravity unless stuck or without physics.
    pub fn finish_flight_motion(&self, vel: &mut Vec3) {
        *vel = vel.scale(f64::from(0.99_f32));
        if !self.no_physics && !self.in_ground && !self.no_gravity {
            *vel = vel.add_vector(Vec3::new(0.0, -0.05, 0.0));
        }
    }
    /// `ThrownTrident.tick`'s Loyalty return: pulled up and towards the owner's eye.
    pub fn loyalty_pull(&mut self, pos: &mut Vec3, vel: &mut Vec3, owner_eye: Vec3) {
        let v = Vec3::new(
            owner_eye.x - pos.x,
            owner_eye.y - pos.y,
            owner_eye.z - pos.z,
        );
        pos.y += v.y * 0.015 * f64::from(self.loyalty);
        let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt().max(1e-9);
        let accel = 0.05 * f64::from(self.loyalty);
        *vel = Vec3::new(
            vel.x * 0.95 + v.x / len * accel,
            vel.y * 0.95 + v.y / len * accel,
            vel.z * 0.95 + v.z / len * accel,
        );
    }
}
pub const HALF: f64 = 0.25;

impl crate::entity_rules::EntityRules for ThrownTrident {}
sunrise_mod_runtime::impl_attachment_lifetime!(ThrownTrident);
