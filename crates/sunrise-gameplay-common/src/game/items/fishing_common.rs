use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::{HookSyncRandom, RandomSource},
};
use sunrise_level::random_source;
use sunrise_world::{linear_interpolation::LinearInterpolation, stepped_interpolation::PosRot};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Flying,
    Bobbing,
    Hooked(u32),
}

/// A bobber's body; its id, UUID, position, velocity and own random live in the store.
pub struct Hook {
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    /// `Projectile.getOwner`: the player who cast it.
    pub owner_ref: Option<sunrise_sim::store::owner::EntityOwner>,
    pub previous: Vec3,
    pub state: State,
    /// `FishingHook.hookedIn`: set in `onHitEntity`, transitioned to `State::Hooked` on the next tick.
    pub hooked_in: Option<u32>,
    /// `Projectile.leftOwner`: until true, caster's root-vehicle tree is excluded from hits.
    pub left_owner: bool,
    /// `Entity.yRot` updated on `Projectile.updateRotation` and `ProjectileDeflection.REVERSE`.
    pub yaw: f32,
    /// `Entity.xRot` updated on `Projectile.updateRotation`.
    pub pitch: f32,
    /// `Entity.yRotO` and `xRotO`: the yaw and pitch when its tick began (`setOldPosAndRot`),
    /// which `Projectile.updateRotation` eases from; `ProjectileDeflection.REVERSE` turns the
    /// old yaw with the yaw.
    pub previous_yaw: f32,
    pub previous_pitch: f32,
    pub last_deflected_by: Option<u32>,
    pub sync_delta: sunrise_sim::store::entity_store::SyncBits,
    pub tick_count: i32,
    pub life: i32,
    pub ground: sunrise_world::ground_support::GroundState,
    /// `Entity.fallDistance`, which a powder snow block reads.
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: a cobweb or powder snow it went through; the next move scales by it.
    pub stuck: Vec3,
    pub nibble: i32,
    pub time_until_lured: i32,
    pub time_until_hooked: i32,
    pub fish_angle: f32,
    pub out_of_water: i32,
    pub open_water: bool,
    pub luck: i32,
    pub lure: i32,
    /// The fishing medium it last floated in outside water (`native_fishing_medium`): the
    /// table its catch rolls and the wait it draws. None in water.
    pub medium: Option<HookMedium>,
    /// The position a server's update put it heading for.
    pub lerp: LinearInterpolation,
    /// `FishingHook.syncronizedRandom`, reseeded each tick; never the entity's own random.
    pub sync_random: HookSyncRandom,
    /// The bobber's base entity state, which is never saved.
    pub base: crate::game::native_entity_base::NativeEntityBase,
}

sunrise_mod_runtime::impl_attachment_lifetime!(Hook);

/// What a hook keeps of the mod's fishing medium it floats in, on the server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookMedium {
    /// The mod that answered.
    pub mod_id: &'static str,
    /// The table the mod answered, as it answered it: the catch checks it.
    pub loot_table: Option<String>,
    pub lure_ticks: Option<[i32; 2]>,
}

pub const SIZE: f64 = 0.25;

pub fn bounds(p: Vec3) -> Aabb {
    let h = SIZE / 2.0;
    Aabb::new(
        Vec3::new(p.x - h, p.y, p.z - h),
        Vec3::new(p.x + h, p.y + SIZE, p.z + h),
    )
}

/// The medium a mod answered, when the hook is in it: in the block of its
/// surface or below, as a hook is in water anywhere in a water block. A
/// surface that is not finite is no medium.
pub fn inside_medium(position: Vec3, medium: &mod_api::FishingMedium) -> bool {
    medium.surface.is_finite() && position.y < medium.surface.floor() + 1.0
}

/// `FishingHook.syncronizedRandom.setSeed`'s argument: the UUID's least bits xor the game time.
pub fn synchronized_seed(uuid: [i32; 4], game_time: i64) -> i64 {
    let least = (i64::from(uuid[2]) << 32) | i64::from(uuid[3] as u32);
    least ^ game_time
}

/// `FishingHook.syncronizedRandom`, reseeded every tick from the hook's UUID and the game
/// time so the server and its clients draw alike. Kept off the level's random,
/// whose draws must stay in vanilla's order.
pub fn synchronized_random(uuid: [i32; 4], game_time: i64) -> HookSyncRandom {
    let mut random = HookSyncRandom::for_hook(random_source::create());
    random.set_seed(synchronized_seed(uuid, game_time));
    random
}

/// `FishingHook.onSyncedDataUpdated` on DATA_BITING: the downward plunge,
/// `-0.4F * Mth.nextFloat(syncronizedRandom, 0.6F, 1.0F)`, in float as vanilla.
pub fn bite_impulse(r: &mut impl RandomSource) -> f64 {
    // Mth.nextFloat(random, min, max): `random.nextFloat() * (max - min) + min`.
    f64::from(-0.4f32 * (r.next_float() * (1.0f32 - 0.6f32) + 0.6f32))
}

/// `FishingHook.onHitBlock`: `getDeltaMovement().normalize().scale(hit.distanceTo(this))`,
/// where `HitResult.distanceTo` is the *squared* distance to the hook: the bobber
/// springs back a little off a wall instead of stopping dead.
pub fn rebound(velocity: Vec3, hit: Vec3, at: Vec3) -> Vec3 {
    velocity.normalize().scale(hit.distance_squared(at))
}

/// The `onGround` of a server's update (`handleMoveEntity`), except that a
/// hook resting on the ground stays so while the update does not lift it: the
/// server's tracker can send the flag a tick behind the landing.
pub fn resting(was: bool, at: Vec3, target: [f64; 3], sent: bool) -> bool {
    sent || (was && target[1] <= at.y + 1.0e-3)
}

impl Hook {
    /// `FishingHook.tick` returns before `applyEffectsFromBlocks` while it
    /// holds an entity.
    pub fn applies_block_effects(&self) -> bool {
        !matches!(self.state, State::Hooked(_))
    }
    /// `FishingHook.getHookedIn`, by entity id.
    pub fn hooked_in(&self) -> Option<u32> {
        self.hooked_in.or(match self.state {
            State::Hooked(id) => Some(id),
            _ => None,
        })
    }
    /// `FishingHook.isOpenWaterFishing`.
    pub fn open_water(&self) -> bool {
        self.open_water
    }
    /// `Entity.applyEffectsFromBlocks` after the bobber's move: cobwebs and powder snow make it stuck, bubble columns push; returns the columns it is at the top of.
    pub fn apply_block_effects(
        &mut self,
        motion: sunrise_sim::motion::BodyMotion<'_>,
        (from, to): (Vec3, Vec3),
        (wanted, moved): (Vec3, Vec3),
        vel: &mut Vec3,
    ) -> Vec<sunrise_core::position::BlockPos> {
        use sunrise_sim::falling_block::Inside;
        let (world, facts) = (motion.world, motion.facts);
        let registry = motion.collision.registry();
        let mut tops = Vec::new();
        let effects = sunrise_sim::falling_block::Effects {
            bounds,
            from,
            to,
            original: sunrise_sim::entities::move_applies(wanted, moved).then_some(wanted),
        };
        let stuck = sunrise_sim::falling_block::apply_effects_from_blocks_of(
            effects,
            vel,
            &mut self.fall_distance,
            &mut tops,
            |p| match &*facts.get(world.block(p.x, p.y, p.z)).name {
                "minecraft:cobweb" => Inside::Cobweb,
                "minecraft:powder_snow" => Inside::PowderSnow,
                _ => sunrise_sim::motion::bubble_column_at(
                    world,
                    registry,
                    facts,
                    motion.collision,
                    p,
                )
                .map_or(Inside::Nothing, Inside::BubbleColumn),
            },
        );
        if let Some(multiplier) = stuck {
            self.stuck = multiplier;
        }
        tops
    }
    /// A server's update of this client's own hook (`handleMoveEntity` also
    /// sets `onGround`).
    pub fn move_to(&mut self, at: Vec3, target: [f64; 3], on_ground: bool) {
        self.ground.on_ground = resting(self.ground.on_ground, at, target, on_ground);
        let entity = PosRot {
            position: at.components(),
            yaw: self.yaw,
            pitch: self.pitch,
        };
        self.lerp.interpolate_to(entity, Some(target), None);
    }
    pub fn sync_delta(&self) -> sunrise_sim::store::entity_store::SyncBits {
        self.sync_delta
    }
    pub fn request_sync(&mut self, bits: sunrise_sim::store::entity_store::SyncBits) {
        self.sync_delta.insert(bits);
    }
    pub fn take_sync_delta(&mut self) -> sunrise_sim::store::entity_store::SyncBits {
        std::mem::replace(
            &mut self.sync_delta,
            sunrise_sim::store::entity_store::SyncBits::EMPTY,
        )
    }
    /// A hook a server sent (`handleAddEntity`), drawn and never ticked here; `at` seeds `previous`.
    pub fn remote(at: Vec3) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            owner_ref: None,
            previous: at,
            state: State::Flying,
            hooked_in: None,
            left_owner: false,
            yaw: 0.0,
            pitch: 0.0,
            previous_yaw: 0.0,
            previous_pitch: 0.0,
            last_deflected_by: None,
            sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
            tick_count: 0,
            life: 0,
            ground: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            nibble: 0,
            time_until_lured: 0,
            time_until_hooked: 0,
            fish_angle: 0.0,
            out_of_water: 0,
            open_water: true,
            luck: 0,
            lure: 0,
            medium: None,
            lerp: LinearInterpolation::default(),
            sync_random: HookSyncRandom::for_hook(random_source::create()),
            base: Default::default(),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Hook {
    pub fn set_hooked_in(&mut self, id: u32) {
        self.hooked_in = Some(id);
        self.state = State::Hooked(id);
    }
}
