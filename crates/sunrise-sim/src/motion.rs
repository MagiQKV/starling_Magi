//! Stored movement state for the resident scene. This binds the validated air,
//! jump, collision, support, restitution and stored health bindings, and
//! powder snow's block-inside effects and freezing. Entity lifecycle, other
//! block-inside effects and audiovisual event consumers remain separate work.
mod hurt;
#[cfg(test)]
mod hurt_tests;
mod integrate;
mod player_init;
#[path = "motion/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
mod pose_update;
use crate::{
    Result, assets::Assets, collisions::SceneCollisions, living_attributes::attribute_error,
    mobs::LivingLend, store::entity_store::SyncBits, world::World,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
};
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3, VoxelShape, traverse_blocks, trig},
    position::BlockPos,
    random::LegacyRandom,
    random::RandomSource,
};
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::{
    attribute_map::ValueKind,
    attributes::{
        Modifier, Operation,
        entity::{AttributeId, Catalog},
        live::{Key, LiveAttributes, Supplier},
    },
    block_collision::BlockCollisionRegistry,
    block_landing::BlockLandingRegistry,
    climbing::{self, ClimbingRegistry, ClimbingWorld},
    collision_context::{CollisionContext, CollisionEntity, CollisionItem},
    collision_exclusions,
    edge_backoff::{self, EdgeBackoffInput, EdgeBackoffWorld},
    entity_move::{self, CollisionFlags, EntityMoveWorld, MovementHistory, MoverType},
    entity_obstruction::EntityIdentity,
    ground_support::{GroundState, find_supporting_block},
    living_air::LivingAirWorld,
    living_fall::ImpulseContext,
    living_motion::{self, LivingMotionWorld},
    move_gate::MoveGate,
    movement_emission::{
        self as emission, MovementDistances, MovementEmission, MovementEmissionWorld, MovementEvent,
    },
    movement_properties::{
        BoundMovementProperties, MovementBlockError, MovementBlockProvider, MovementProperties,
        MovementTags, NoFactorEdits, RegistryMovementWorld,
    },
    movement_restitution::{self, RestitutionInput, RestitutionWorld},
    movement_statistics::{self, MovementStat, MovementStatisticsWorld},
    movement_support::{self, MovementLocation},
    registry::{BlockStateId, BlockTableFile},
    world_movement::MovementRequest,
    worldgen::tags::TagDefinitions,
};
mod body_restitution;
mod exclusions;
mod restitution;
pub use body_restitution::{BodyCollision, BodyContact, BodyMotion, BodyMove, BodyRestitution};
pub mod section_writes;

/// `Entity.random` of a client's copy of entity `id` first seen at `position`: vanilla's is its
/// own (`RandomSource.create()`), drawn on by nothing else; this one is seeded from the two.
pub fn entity_random(id: u32, position: Vec3) -> LegacyRandom {
    let mut random = LegacyRandom::new(
        i64::from(id).wrapping_mul(0x5DEE_CE66D)
            ^ (position.x.to_bits() as i64)
            ^ (position.z.to_bits() as i64).rotate_left(17),
    );
    let _ = random.next_int();
    random
}

/// `SlimeBlock.stepOn`: a slow walk or slide on slime drags the horizontal
/// speed (`0.4 + |dy| * 0.2`); a fast vertical speed leaves it alone.
pub fn slime_step_on_scale(velocity_y: f64) -> Option<f64> {
    let abs_delta_y = velocity_y.abs();
    (abs_delta_y < 0.1).then_some(0.4 + abs_delta_y * 0.2)
}

/// A living entity jumped (`LivingEvent.LivingJumpEvent`); `velocity` is its motion right after
/// the jump.
#[inline(never)]
pub fn native_living_jump(context: &LoopContext, entity: u32, kind: &str, velocity: [f64; 3]) {
    crate::native_client_hooks::living_jump(context, entity, kind, velocity);
}

/// A living entity's jump power is about to be used (beyond NeoForge: there is no counterpart).
/// Mods may change it; `living` lends the jumping entity's body for their reads. Fires on replayed
/// ticks too, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_living_jump_power(context: &LoopContext, living: LivingLend<'_>, power: &mut f32) {
    crate::native_client_hooks::living_jump_power(context, living, power);
}

/// A living entity's movement speed is about to drive its travel (beyond NeoForge: there is no
/// counterpart). Mods may change it. Fires on replayed ticks too, so a listener must be a pure
/// function of its inputs.
#[inline(never)]
pub fn native_living_speed(context: &LoopContext, living: LivingLend<'_>, speed: &mut f32) {
    crate::native_client_hooks::living_speed(context, living, speed);
}

/// A living entity's airborne acceleration is about to be used (beyond NeoForge: there is no
/// counterpart). Mods may change it. Fires on replayed ticks too, so a listener must be a pure
/// function of its inputs.
#[inline(never)]
pub fn native_living_flying_speed(context: &LoopContext, living: LivingLend<'_>, speed: &mut f32) {
    crate::native_client_hooks::living_flying_speed(context, living, speed);
}

/// The player's crouch edge backoff asks whether it is staying on the ground surface
/// (`Player.isStayingOnGroundSurface`; beyond NeoForge: there is no counterpart). Mods may change it.
/// Fires on replayed ticks too, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_player_stays_on_ground_surface(
    context: &LoopContext,
    entity: u32,
    staying: &mut bool,
) {
    crate::native_client_hooks::player_stays_on_ground_surface(context, entity, staying);
}

/// The current a fluid block pushes with (`FlowingFluid.getFlow`) is about to push an entity
/// (beyond NeoForge: there is no counterpart). Mods may change it. Fires on replayed ticks too, so a
/// listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_fluid_flow(context: &LoopContext, fluid: &str, pos: BlockPos, flow: &mut [f64; 3]) {
    crate::native_client_hooks::fluid_flow(context, fluid, pos, flow);
}

/// `FlowingFluid.getFlow` as it pushes an entity: the vanilla vector, then `fluid_flow`.
pub(crate) fn pushing_flow<W: sunrise_world::fluid_flow::FluidFlowWorld>(
    context: &LoopContext,
    world: &mut W,
    state: sunrise_world::fluid::FluidState,
    pos: BlockPos,
) -> std::result::Result<Vec3, W::Error> {
    let flow = sunrise_world::fluid_flow::flow_at(world, state, pos)?;
    let mut edited = [flow.x, flow.y, flow.z];
    native_fluid_flow(context, state.kind().name(), pos, &mut edited);
    Ok(Vec3::new(edited[0], edited[1], edited[2]))
}

mod auto_jump;
pub(crate) mod environment;
mod fluids;
pub mod ladder;
pub mod surface;
mod travel;
pub use fluids::{
    BubbleColumn, FluidClip, FluidRayProvider, FluidResources, FluidTags, LAVA, PlayerFluids,
    RiddenBoat, SwimEntry, WATER, bubble_column_at, bubble_column_push, bubble_column_push_over,
    bubble_column_surfaces, clip_world_with_fluids,
};
pub(crate) use surface::ModBlockFactors;
#[cfg(any(test, feature = "test-dry-side"))]
pub use surface::dry_side;
pub use surface::{
    FrictionLevel, SideLevel, block_friction, native_block_jump_factor, native_block_speed_factor,
    native_is_ladder, read_friction,
};

pub struct MotionResources {
    player_supplier: Supplier,
    player_movement_speed: AttributeId,
    initial_player_health: crate::health::PlayerHealth,
    pub blocks: BoundMovementProperties,
    // LOOKUP
    pub climbable: BTreeSet<String>,
    /// The bound BlockTags.CAUSES_SUFFOCATION predicate input.
    pub causes_suffocation: BTreeSet<String>, // LOOKUP
    /// `BlockTags.SOUL_SPEED_BLOCKS`: what Soul Speed's effects look for.
    pub soul_speed_blocks: BTreeSet<String>, // LOOKUP
    /// `LivingEntity.onClimbable` tags plus open trapdoors above a ladder.
    pub climbing: ClimbingRegistry<'static>,
    // LOOKUP
    pub fall_reset: BTreeSet<String>,
    /// `BlockTags.INSIDE_STEP_SOUND_BLOCKS`.
    pub inside_step_sound: BTreeSet<String>, // LOOKUP
    /// `BlockTags.COMBINATION_STEP_SOUND_BLOCKS`.
    pub combination_step_sound: BTreeSet<String>, // LOOKUP
    /// `BlockTags.CRYSTAL_SOUND_BLOCKS`: blocks that chime under footsteps.
    pub crystal_sound: BTreeSet<String>, // LOOKUP
    pub landing: BlockLandingRegistry,
    pub health: crate::health::HealthResources,
    pub fluids: FluidResources,
}
impl MotionResources {
    /// [`Self::load_with_facts`] with the block facts decoded here.
    pub fn load(root: &Path, assets: &Assets) -> Result<Self> {
        Self::load_with_facts(
            root,
            assets,
            &crate::blocks::BlockFacts::load(root, assets.registry)?,
        )
    }
    /// The motion tables, with the block facts the game already decoded
    /// (decoding `gameplay-facts.json` again costs a second or more and, with
    /// a big modpack, hundreds of megabytes while it runs).
    pub fn load_with_facts(
        root: &Path,
        assets: &Assets,
        facts: &crate::blocks::BlockFacts,
    ) -> Result<Self> {
        Self::load_with_conditions(
            root,
            assets,
            facts,
            &sunrise_world::conditions::LoadConditions::vanilla(),
            Ok,
        )
    }
    /// Load motion tables using the startup inventory for damage definitions.
    /// Finalize the attribute catalog before binding the player to its defaults.
    ///
    /// Replaceable (#7161): a mod's weave entry may take the motion tables as they load (a
    /// movement-table library binding registered factors). So that one compiled copy stands for
    /// every call, `finalize_attributes` is a plain function, not a closure.
    #[sunrise_mod_api_macros::replaceable]
    pub fn load_with_conditions(
        root: &Path,
        assets: &Assets,
        facts: &crate::blocks::BlockFacts,
        conditions: &sunrise_world::conditions::LoadConditions,
        finalize_attributes: fn(Catalog) -> Result<Catalog>,
    ) -> Result<Self> {
        let (player_supplier, maximum_health, player_movement_speed) =
            player_init::load_player_attributes(root, finalize_attributes)?;
        let file = BlockTableFile::open(&root.join("movement-properties.nbt"), assets.registry)?;
        let properties = MovementProperties::from_table(file.table("movement")?)?;
        // LOOKUP
        let bundle: BTreeMap<String, String> =
            sunrise_world::json_file::read(&root.join("block-tags.json"))?;
        let mut definitions = TagDefinitions::with_conventions("block")?;
        // ORDER-FREE: each tag is bound by name into sorted sets, never by file order.
        for (name, text) in bundle {
            definitions.apply_json(&name, "vanilla", &text)?;
        }
        let built = definitions
            .bind(|name, _| assets.registry.default_state(name).map(|_| name.to_owned()));
        // Assets::load reports unresolved block tags. An omitted tag has no members here.
        let tag = |name: &str| {
            built
                .tags
                .get(name)
                .into_iter()
                .flatten()
                .cloned()
                .collect()
        };
        let climbing = ClimbingRegistry::new(
            assets.registry,
            &tag("minecraft:trapdoors"),
            &tag("minecraft:climbable"),
            &tag("minecraft:can_glide_through"),
        )?;
        let health = crate::health::HealthResources::load_with_conditions(root, conditions)?;
        Ok(Self {
            landing: crate::landing::load(root, &properties)?,
            initial_player_health: crate::health::PlayerHealth::initial(&health, maximum_health)?,
            health,
            fluids: FluidResources::new(assets, facts)?,
            player_supplier,
            player_movement_speed,
            blocks: properties.bind(&MovementTags {
                fences: tag("minecraft:fences"),
                walls: tag("minecraft:walls"),
                suppresses_bounce: tag("minecraft:suppresses_bounce"),
            })?,
            climbable: tag("minecraft:climbable"),
            causes_suffocation: tag("minecraft:causes_suffocation"),
            soul_speed_blocks: tag("minecraft:soul_speed_blocks"),
            climbing,
            fall_reset: tag("minecraft:fall_damage_resetting"),
            inside_step_sound: tag("minecraft:inside_step_sound_blocks"),
            combination_step_sound: tag("minecraft:combination_step_sound_blocks"),
            crystal_sound: tag("minecraft:crystal_sound_blocks"),
        })
    }
    pub fn attributes(&self) -> &Arc<Catalog> {
        self.player_supplier.catalog()
    }
}

/// What the `location_changed` enchantment effects (Soul Speed) need to know
/// between ticks.
#[derive(Clone, Debug, Default)]
pub struct LocationEffects {
    /// `MovementAffectedByPredicate`: the block under the player
    /// (`getBlockPosBelowThatAffectsMyMovement`) is in `#minecraft:soul_speed_blocks`.
    pub on_soul_speed_block: bool,
    /// `LivingEntity.lastPos`: the block the player was in last tick.
    pub block: Option<BlockPos>,
    /// A landing ran `onChangedBlock` (`LivingEntity.checkFallDamage`).
    pub landed: bool,
    /// The Soul Speed level of the boots seen last tick (0: none).
    pub boots_level: u32,
    /// The Soul Speed level whose attribute modifiers are on the player (0: none).
    pub applied_level: u32,
}

/// Ordered requests and phase records for world/audio/network consumers. Landing
/// hurt dispatch updates stored health synchronously before these are drained.
#[derive(Clone, Copy, Debug)]
pub enum MotionEvent {
    Waypoint {
        receiver: bool,
        enabled: bool,
    },
    Health(crate::health::HealthEvent),
    /// `LivingEntity.handleDamageEvent`: the hurt sound the player hears.
    HurtSound(&'static str),
    Fall(crate::landing::FallEvent),
    /// `ServerPlayer.resetFallDistance`: where the fall ended, even if the
    /// block or fluid effects move the player again before this turn ends.
    FallDistanceReset(Vec3),
    Recorded {
        mover: MoverType,
        movement: Vec3,
    },
    Landing {
        dy: f64,
        grounded: bool,
        state: BlockStateId,
        position: BlockPos,
    },
    /// `Entity.walkingStepSound` on this block: `Player.playStepSound`
    /// mutes it (`playMuffledStepSound`) under a swim sound in water or
    /// under a combination block's own step.
    Emission {
        position: BlockPos,
        state: BlockStateId,
        muffled: bool,
    },
    /// `Entity.playAmethystStepSound`: `block.amethyst_block.chime`.
    Chime {
        volume: f32,
        pitch: f32,
    },
    /// `Entity.waterSwimSound`: `entity.player.swim`.
    Swim {
        volume: f32,
        pitch: f32,
    },
    Bounce {
        position: BlockPos,
        state: BlockStateId,
        fall_distance: f64,
    },
    /// `PowderSnowBlock.entityInside`'s server particle: one snowflake at
    /// `position` with `velocity` (`RandomizationType.ALTERNATIVE`).
    Snowflake {
        position: Vec3,
        velocity: Vec3,
    },
    /// `ServerPlayer.onInsideBlock`: the enter_block criterion trigger.
    EnterBlock {
        state: BlockStateId,
    },
    /// `NetherPortalBlock.entityInside`: the player's box swept through a
    /// nether portal block.
    InsidePortal {
        pos: BlockPos,
    },
    /// `LayeredCauldronBlock.handleEntityOnFireInside`: a burning player in
    /// a water or powder snow cauldron; the server lowers its fill level.
    CauldronExtinguish {
        pos: BlockPos,
    },
    /// `PowderSnowBlock.entityInside` (runBefore EXTINGUISH): a burning
    /// player in powder snow destroys the block, without drops.
    PowderSnowMelt {
        pos: BlockPos,
    },
    /// `WitherRoseBlock.entityInside`: the player's box swept through a
    /// wither rose; the server adds its Wither unless peaceful.
    InsideWitherRose,
    /// A `step_on` part's `EntityWrite::AddEffect`: the server adds the effect.
    InsideEffect {
        id: &'static str,
        duration: i32,
        amplifier: u8,
    },
    /// `ServerPlayer.checkFallDamage` after a mace smash: block particles
    /// from the landing block, more the further the fall.
    SmashLanding {
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
    },
    /// `Entity.doWaterSplashEffect`: the player's splash (or high-speed
    /// splash) sound at its position...
    Splash {
        high_speed: bool,
        volume: f32,
        pitch: f32,
    },
    /// ...its BUBBLE (else SPLASH) particles...
    SplashParticle {
        bubble: bool,
        position: Vec3,
        velocity: Vec3,
    },
    /// ...and the SPLASH game event.
    SplashEvent,
    /// `Entity.sendBubbleColumnParticles`: a SPLASH (or BUBBLE) particle
    /// over the top of a bubble column the player rides.
    BubbleColumnParticle {
        bubble: bool,
        position: Vec3,
    },
    /// `HoneyBlock.maybeDoSlideEffects` for a player sliding down the side of
    /// the honey block at `pos`: its slide sound, and the server's entity
    /// event 53 (the five block particles at the player).
    HoneySlide {
        pos: BlockPos,
        sound: bool,
        particles: bool,
    },
    /// Entity event 67 (`LivingEntity.makeDrownParticles`): the bubbles
    /// around a drowning player (8, or the count a mod set).
    Drown(i32),
}
#[derive(Clone)]
pub struct PlayerMotion {
    /// Entity-owned random stream, independent of the level. Like mobs, a new
    /// body seeds it from its initial identity/position without drawing from the
    /// level. It lives with this body (including guest turns), not player NBT.
    pub random: sunrise_core::random::EntityRandom,
    pub swimming: bool,
    /// `Entity.isPassenger()`: this body rides a vehicle. `Entity.updateSwimming`
    /// needs it false, so the server's copy of a guest who boards a boat while
    /// swimming is not left in the swimming box in the seat (#4427).
    pub is_passenger: bool,
    pub fire_ticks: i32,
    /// Unsaved fire immunity granted on this logical side.
    pub mod_fire_immune: bool,
    pub air: i32,
    pub respiration: i32,

    pub position: Vec3,
    pub velocity: Vec3,
    pub ground: GroundState,
    pub collision: CollisionFlags,
    pub history: MovementHistory,
    pub fall_distance: f64,
    /// The packet phase needs the first reset of a tracked server-player fall.
    pub record_fall_reset: bool,
    /// The block fallOn currently running, consumed by its damage call.
    pub(crate) block_landing: Option<(BlockStateId, BlockPos, f64)>,
    pub stuck_multiplier: Vec3,
    /// `Entity.pistonDeltas` and `pistonDeltasGameTime`: how far a moving
    /// block has pushed this entity this tick (0.51 at most on any axis).
    pub piston: sunrise_world::piston_movement::PistonMovement,
    pub yaw: f32,
    pub head_yaw: f32,
    /// The server player's `LivingEntity.yBodyRot`, carried with its body on guest turns.
    pub body_yaw: f32,
    pub jumping: bool,
    pub no_jump_delay: i32,
    pub jump_trigger_time: i32,
    /// Abilities.mayfly / flying (creative flight).
    pub may_fly: bool,
    /// `Player.isMobilityRestricted`: blindness, which keeps a sprint from
    /// starting and stops one (`LocalPlayer.isSprintingPossible`).
    pub mobility_restricted: bool,
    /// Abilities.invulnerable (creative): only damage bypassing invulnerability hurts.
    pub invulnerable: bool,
    /// `Player.isSpectator()` (`PlayerInfo` on remote clients): controls `noPhysics` and ground clearing.
    pub spectator: bool,
    /// `MultiPlayerGameMode.isSpectator()` on remote clients; matches `spectator` on a server.
    pub local_spectator: bool,
    pub flying: bool,
    /// Client-side `Abilities.flyingSpeed`, adjusted by the spectator scroll wheel.
    pub flying_speed: f32,
    /// The jump key last tick (LocalPlayer.aiStep's wasJumping).
    pub was_jumping: bool,
    /// `LocalPlayer.autoJumpEnabled` (the Auto-Jump option) and
    /// `autoJumpTime`; `was_auto_jump` is this tick's `wasAutoJump`.
    pub auto_jump_enabled: bool,
    pub auto_jump_time: i32,
    pub was_auto_jump: bool,
    /// `input.getMoveVector()` this tick (before `modifyInput`).
    pub move_vector: [f32; 2],
    /// `LocalPlayer.xxa` / `zza`: the move vector after `modifyInput`.
    pub applied_input: [f32; 2],
    /// A usable glider (elytra) is worn; the game sets it each tick.
    pub glider: bool,
    /// The view pitch (xRot), for gliding.
    pub pitch: f32,
    /// Gliding (shared flag 7) and LivingEntity.fallFlyTicks.
    pub fall_flying: bool,
    /// Asleep in a bed (`LivingEntity.isSleeping`): the sleeping pose.
    pub sleeping: bool,
    pub fall_fly_ticks: i32,
    /// The server saw the glide end last tick (`updateFallFlying`'s `canGlide`
    /// failed): the cleared flag reaches the client at its next tick.
    pub glide_ending: bool,
    /// The server owns the glide flag (`Player.setSharedFlag(7, ...)` comes
    /// only from its `DATA_SHARED_FLAGS_ID`): the client of a server never
    /// ends a glide itself, as `LocalPlayer` does not —
    /// `LivingEntity.updateFallFlying` clears the flag on the server only, and
    /// the client applies the synced data when `SetEntityData` is handled.
    pub server_owns_glide: bool,
    /// Glider durability to take this tick (updateFallFlying).
    pub glider_wear: u32,
    /// Soul Speed's `location_changed` bookkeeping.
    pub location_effects: LocationEffects,
    /// `LivingEntity.autoSpinAttackTicks` and `autoSpinAttackDmg`: Riptide's
    /// spin. The damage stays until the game has dealt the hit.
    pub auto_spin_attack_ticks: i32,
    pub auto_spin_attack_dmg: f32,
    /// The stack supplied to Player.startAutoSpinAttack, including its components.
    pub auto_spin_attack_item: Option<crate::items::ItemStack>,
    /// The living entities the game put near a spinning player (id, box).
    pub spin_targets: Vec<(u32, Aabb)>,
    /// The entity the spin touched this tick (`doAutoAttackOnTouch`).
    pub spin_hit: Option<u32>,
    pub sprinting: bool,
    pub sprint_input: crate::sprint::SprintState,
    pub shift_key_down: bool,
    pub local_crouching: bool,
    pub pose: crate::pose::Pose,
    /// A pose a mod holds (`EntityRef::set_pose` with `hold`): `update_player_pose` keeps it
    /// instead of taking `Player::getDesiredPose`, until the mod releases it.
    pub held_pose: Option<crate::pose::Pose>,
    pub dimensions: crate::pose::Dimensions,
    /// What `entity_size` answered for this body's pose and vanilla size (see
    /// `game/modding/entity_sizes.rs`); `refresh_dimensions` keeps it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
    /// Standing, crouching and swimming answers resolved before motion; cloned with replay state.
    pub pose_fit_sizes: [Option<crate::pose::SizeAnswer>; 3],
    /// The `minecraft:scale` the dimensions were last built with
    /// (`Entity.refreshDimensions`), for the poses the body takes before it
    /// next refreshes.
    pub scale: f32,
    pub speed: f32,
    /// The item in the selected hotbar slot (`getMainHandItem`), `None` for an empty hand: what a
    /// block's collision shape reads through `EntityCollisionContext`. Kept by the side that owns
    /// the body, like `item_use_speed`.
    pub main_hand: Option<std::sync::Arc<str>>,
    /// `LocalPlayer.itemUseSpeedMultiplier` while using an item (not riding).
    pub item_use_speed: Option<f32>,
    /// `LocalPlayer.isSlowDueToUsingItem`: an item in use whose `use_effects`
    /// do not allow sprinting.
    pub item_use_slows_sprint: bool,
    /// `LocalPlayer.moveTowardsClosestSpace`'s new x and z speeds this tick,
    /// worked out by the caller (which knows the blocks); applied before the
    /// move.
    pub nudge: [Option<f64>; 2],
    pub last_climbable: Option<BlockPos>,
    /// Result of the latest `LivingEntity.onClimbable` query.
    pub on_climbable: bool,
    /// `Entity.moveDist`, `flyDist` and `nextStep`: footsteps come once per
    /// metre walked, not once per move.
    pub steps: MovementDistances,
    /// `Entity.crystalSoundIntensity` and `lastCrystalSoundPlayTick`: the
    /// amethyst chime grows with steps taken close together.
    pub crystal_sound_intensity: f32,
    pub last_crystal_sound_play_tick: i32,
    pub sync: SyncBits,
    /// Moved by an ender pearl (`ServerPlayer.teleport`): a server sends the
    /// position packet even when the player lands where they stood. The
    /// server takes it at the end of a guest's turn.
    pub teleported: bool,
    /// The position packet's `Relative.DELTA_*` flags of the teleport that
    /// set `teleported` (`TeleportCommand.performTeleport`): a relative axis
    /// keeps its motion, an absolute one is a zero change. Read with
    /// `teleported` at the end of a guest's turn.
    pub teleported_delta: [bool; 3],
    /// How many teleports have been queued for the turn's end: it only grows, so a replaced one shows.
    pub teleport_seq: u64,
    pub events: Vec<MotionEvent>,
    pub attributes: LiveAttributes<Box<dyn sunrise_world::attributes::live::Identities>>,
    walking_speed_attribute: Key,
    pub impulse: ImpulseContext,
    /// `ServerPlayer.spawnExtraParticlesOnFall`: a mace smash on a grounded
    /// target makes the next landing throw up the block below.
    pub spawn_extra_particles_on_fall: bool,
    pub health: crate::health::PlayerHealth,
    /// Status effects and armor protection seen by movement and damage.
    pub status: crate::effects::StatusFlags,
    /// Water and lava around the player (`Entity.fluidInteraction`).
    pub fluids: PlayerFluids,
    /// `Entity.isInPowderSnow` / `wasInPowderSnow`.
    pub in_powder_snow: bool,
    pub was_in_powder_snow: bool,
    /// `Entity.DATA_TICKS_FROZEN`.
    pub ticks_frozen: i32,
    /// Leather boots on the feet (`PowderSnowBlock.canEntityWalkOnPowderSnow`).
    pub leather_boots: bool,
    /// An armor piece in `#freeze_immune_wearables` (`LivingEntity.canFreeze`).
    pub freeze_immune: bool,
    /// `Entity.oldPosition`: where this tick started.
    pub old_position: Vec3,
    /// The server's copy of a player another client moves (a LAN guest), while
    /// it travels on the server: `isLocalInstanceAuthoritative` is false, so
    /// its moves check no fall damage.
    pub server_copy: bool,
    /// A tick played again (`replayed_tick`): the notifications of what it did (`living_jump`,
    /// `living_fall`, `player_flyable_fall`) don't fire. What its movement asks (block parts'
    /// answers, the movement value hooks) still answers, as on any tick.
    pub(crate) replaying: bool,
    /// The span of `events` a wall hit on the server's copy pushed (sound and
    /// damage): `server_travel` keeps them while it drops the simulated moves.
    pub wall_hit_events: Option<std::ops::Range<usize>>,
    /// A client's copy of its own player (`Level.isClientSide`): only the
    /// server hurts it (`Entity.hurt` does nothing on a client) and ticks its
    /// food (`ServerPlayer.tick`). Its hurt animation comes from the server.
    pub client_side: bool,
    /// The player's entity id (a guest's, set as its turn starts).
    pub entity_id: i32,
    /// The player's client has loaded the world since its last respawn or
    /// level change (`ServerGamePacketListenerImpl.hasClientLoaded`); a guest's
    /// turn takes it from its connection.
    pub client_loaded: bool,
    /// `Entity.applyEffectsFromBlocks` runs after travel (always in the game;
    /// differential fixtures turn it off where their reference does).
    pub block_effects: bool,
    /// The last hurts taken (`hurt_blocking`), newest last, for tests and
    /// the control socket's `hurtlog`.
    pub hurt_log: Vec<crate::health::HurtRecord>,
    /// The last melee attacks made on mobs, newest last.
    pub attack_log: Vec<crate::health::AttackRecord>,
    /// The level's world border, whose walls stop the player's movement
    /// from inside (the game keeps it current; None: no border).
    pub border: Option<sunrise_core::geometry::border::BorderGeometry>,
    /// A mod's boxes in which the level's blocks don't stop this player (#3717).
    pub collision_exclusions: sunrise_world::collision_exclusions::CollisionExclusions,
}
impl PlayerMotion {
    /// Queues a position packet for the turn's end, replacing one still waiting.
    pub fn queue_teleport(&mut self, delta: [bool; 3]) {
        self.teleported = true;
        self.teleported_delta = delta;
        self.teleport_seq += 1;
    }

    pub fn reset_fall_distance(&mut self) {
        if std::mem::take(&mut self.record_fall_reset) {
            self.events
                .push(MotionEvent::FallDistanceReset(self.position));
        }
        self.fall_distance = 0.0;
    }

    pub fn sync_bits(&self) -> SyncBits {
        self.sync | self.health.sync
    }

    pub fn request_sync(&mut self, bits: SyncBits) {
        self.sync
            .insert(bits & (SyncBits::NEEDS | SyncBits::POSITION));
        self.health.request_sync(bits & SyncBits::VELOCITY);
    }

    pub fn ack_sync(&mut self, consumed: SyncBits) {
        self.sync.remove(consumed);
        self.health.ack_sync(consumed);
    }

    pub fn take_sync(&mut self) -> SyncBits {
        let bits = self.sync | self.health.sync;
        self.sync = SyncBits::EMPTY;
        self.health.sync = SyncBits::EMPTY;
        bits
    }

    /// `Entity.setDeltaMovement`: keep only finite values.
    pub(crate) fn set_velocity(&mut self, velocity: Vec3) {
        if velocity.is_finite() {
            self.velocity = velocity;
        }
    }

    /// `ServerGamePacketListenerImpl.handleMovePlayer`: the movement the client
    /// sent is the server copy's own delta movement. A glide's wall hit reads it
    /// as the speed the glide had (`LivingEntity.handleFallFlyingCollisions`'s
    /// moveHorLength); a copy whose travels start from its own last velocity
    /// otherwise keeps a few hundredths there, and no hit reaches the damage.
    pub fn carry_client_movement(&mut self, movement: Vec3) {
        if self.fall_flying {
            self.velocity = movement;
        }
    }
    /// `Player.isSweepAttack`, using the resident player's known horizontal velocity.
    pub fn is_sweep_attack(&self, strength: f32, critical: bool, sword: bool) -> bool {
        let movement = self.velocity;
        let limit = f64::from(self.speed) * 2.5;
        strength > 0.9
            && !critical
            && !self.sprinting
            && self.ground.on_ground
            && movement.x * movement.x + movement.z * movement.z < limit * limit
            && sword
    }
    /// Restore login state once; a later respawn starts with fresh health and food.
    pub fn load_saved_state_once(
        &mut self,
        pending: &mut bool,
        level: &crate::save::Level,
    ) -> Result<()> {
        if std::mem::take(pending) {
            let extra = level.player_extra.as_ref();
            self.fire_ticks = extra
                .and_then(|t| crate::save::number(t.get("Fire")))
                .unwrap_or(0) as i32;
            self.air = extra
                .and_then(|t| crate::save::number(t.get("Air")))
                .unwrap_or(300) as i32;
            // Entity.saveWithoutId's `Invulnerable` flag and its
            // `invulnerable_time` window (#916).
            self.health.permanently_invulnerable = extra
                .and_then(|t| crate::save::number(t.get("Invulnerable")))
                .is_some_and(|v| v != 0);
            self.health.invulnerable_time = extra
                .and_then(|t| crate::save::number(t.get("invulnerable_time")))
                .unwrap_or(0) as i32;
            self.fall_distance = level.fall_distance;
            // LivingEntity.readAdditionalSaveData applies the saved attributes
            // before it reads the health (a raised max_health keeps its hearts).
            self.apply_saved_attributes(extra.and_then(|t| t.get("attributes")));
            self.set_loaded_health(level.health);
            // LivingEntity.readAdditionalSaveData: internalSetAbsorptionAmount.
            self.internal_set_absorption(level.absorption);
            self.health.food.food = level.food;
            self.health.food.saturation = level.saturation;
            self.flying = level.flying;
        }
        Ok(())
    }
    pub fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        self.fire_ticks = if self.invulnerable {
            ticks.min(1)
        } else {
            ticks
        };
    }
    pub fn is_on_fire(&self) -> bool {
        !self.mod_fire_immune && self.fire_ticks > 0
    }
    /// `BaseFireBlock.fireIgnite` for a player: advances the fire delay or adds
    /// 1..=2 ticks, ignites for 8s scaled by `burning_time`, clamps for
    /// invulnerable players, and clears freeze when lit.
    pub fn fire_ignite_contact(&mut self) {
        if self.mod_fire_immune {
            return;
        }
        if let Ok(multiplier) = self.attribute("minecraft:burning_time") {
            let ticks =
                environment::ignite_contact(self.fire_ticks, true, &mut self.random, multiplier);
            self.set_remaining_fire_ticks(ticks);
        }
        if self.fire_ticks >= 0 {
            self.ticks_frozen = 0;
        }
    }
    /// `Player.makeStuckInBlock`: slows non-flying players, resets fall distance,
    /// and resets the tracked impulse.
    pub fn apply_stuck_in_block(&mut self, multiplier: Vec3) {
        if !self.flying {
            self.fall_distance = 0.0;
            self.stuck_multiplier = multiplier;
        }
        self.impulse.try_reset();
    }
    pub fn ignite_for_ticks(&mut self, ticks: i32) -> Result<()> {
        if self.mod_fire_immune {
            return Ok(());
        }
        let scaled = (f64::from(ticks) * self.attribute("minecraft:burning_time")?).ceil() as i32;
        self.set_remaining_fire_ticks(self.fire_ticks.max(scaled));
        self.ticks_frozen = 0;
        Ok(())
    }

    /// LivingEntity.aiStep: speeds too small to matter stop.
    fn drop_tiny_velocity(&mut self) {
        let v = &mut self.velocity;
        if v.x * v.x + v.z * v.z < 9.0e-6 {
            (v.x, v.z) = (0.0, 0.0);
        }
        if v.y.abs() < 0.003 {
            v.y = 0.0;
        }
    }
    /// `Entity.getTicksRequiredToFreeze`.
    pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;
    /// `Entity.getPercentFrozen`.
    pub fn percent_frozen(&self) -> f32 {
        self.ticks_frozen.min(Self::TICKS_REQUIRED_TO_FREEZE) as f32
            / Self::TICKS_REQUIRED_TO_FREEZE as f32
    }
    /// `Entity.isFullyFrozen`.
    pub fn is_fully_frozen(&self) -> bool {
        self.ticks_frozen >= Self::TICKS_REQUIRED_TO_FREEZE
    }
    /// `LivingEntity.canFreeze`: not a spectator, no freeze-immune armor.
    pub fn can_freeze(&self) -> bool {
        !self.spectator && !self.freeze_immune
    }
    /// What powder snow's contextual collision asks of the player.
    pub fn powder_snow_subject(&self) -> crate::collisions::PowderSnowSubject<'static> {
        crate::collisions::PowderSnowSubject {
            fall_distance: self.fall_distance,
            leather_boots: self.leather_boots,
            ..Default::default()
        }
    }
    /// `LivingEntity.tryAddFrost`: the frozen slowdown, on anything but air.
    fn try_add_frost(&mut self, on_air: bool) -> Result<()> {
        if on_air || self.ticks_frozen <= 0 {
            return Ok(());
        }
        let Some(key) = self.attributes.key("minecraft:movement_speed") else {
            return Ok(());
        };
        let Some(handle) = self
            .attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?
        else {
            return Ok(());
        };
        let slow = -0.05f32 * self.percent_frozen();
        let modifier = Modifier::new(
            "minecraft:powder_snow",
            f64::from(slow),
            Operation::AddValue,
        )?;
        self.attributes
            .edit(&handle, |value, observer| {
                value.add_transient(modifier, observer)
            })
            .map_err(attribute_error)?;
        Ok(())
    }
    pub fn bounds(&self) -> Aabb {
        self.dimensions.bounds(self.position)
    }
    pub fn attribute(&self, name: &str) -> Result<f64> {
        let key = self
            .attributes
            .key(name)
            .ok_or_else(|| format!("missing movement attribute {name}"))?;
        Ok(self
            .attributes
            .value(Some(key), ValueKind::Computed)
            .map_err(attribute_error)?)
    }
    /// Add (or remove) a transient attribute modifier, e.g. from equipment
    /// (`LivingEntity.collectEquipmentChanges` applying item modifiers).
    pub fn set_modifier(
        &mut self,
        attribute: &str,
        id: &str,
        amount: f64,
        operation: &str,
        present: bool,
    ) -> Result<()> {
        self.set_modifier_unclamped(attribute, id, amount, operation, present)?;
        if attribute == "minecraft:max_health" {
            self.clamp_health_to_max()?;
        }
        Ok(())
    }
    /// `set_modifier` without the max_health clamp, for a remove-all/re-add
    /// batch that ends with one `clamp_health_to_max` (vanilla only removes
    /// the modifiers that really went away, so the hearts must survive it).
    pub fn set_modifier_unclamped(
        &mut self,
        attribute: &str,
        id: &str,
        amount: f64,
        operation: &str,
        present: bool,
    ) -> Result<()> {
        crate::living_attributes::set_modifier(
            &mut self.attributes,
            attribute,
            id,
            amount,
            operation,
            present,
        )
    }
    /// `LivingEntity.onAttributeUpdated` for `max_health`: a health above the
    /// new maximum drops to it (#8573: health_boost ending at 24/24 leaves 20).
    pub fn clamp_health_to_max(&mut self) -> Result<()> {
        let max = self.attribute("minecraft:max_health")? as f32;
        let health = self.health.health();
        if health > max {
            self.set_health(max, false)?;
        }
        Ok(())
    }
    /// `AttributeMap.pack` in `AttributeInstance.Packed.LIST_CODEC`'s form: the
    /// player's `attributes` list (LivingEntity.addAdditionalSaveData), each
    /// instance's id, base and permanent modifiers.
    pub fn saved_attributes(&self) -> sunrise_core::nbt::Tag {
        self.packed_attributes(true)
    }
    /// `ServerPlayer.restoreFrom`: the attributes a player's new body takes
    /// over from the old one. A body that comes back from a death takes the
    /// base values only (`assignBaseValues`); the same player in another
    /// level (`ServerPlayer.teleport`) is the same entity, with its permanent
    /// modifiers too (`restoreAll`, `assignPermanentModifiers`). A scale of
    /// 0.1 is still 0.1 after a respawn or a trip through a portal (#3684).
    pub fn carried_attributes(&self, restore_all: bool) -> sunrise_core::nbt::Tag {
        self.packed_attributes(restore_all)
    }
    fn packed_attributes(&self, modifiers: bool) -> sunrise_core::nbt::Tag {
        sunrise_core::nbt::Tag::List(crate::living_attributes::pack(&self.attributes, modifiers))
    }
    /// `LivingEntity.getMaxHealth` on the validated player supplier.
    pub fn max_health(&mut self) -> f32 {
        self.attribute("minecraft:max_health")
            .expect("validated player max health") as f32
    }
    /// `AttributeMap.apply` of a saved `attributes` list
    /// (LivingEntity.readAdditionalSaveData): each known attribute takes its
    /// saved base and permanent modifiers; unknown ones are skipped.
    pub fn apply_saved_attributes(&mut self, saved: Option<&sunrise_core::nbt::Tag>) {
        crate::living_attributes::apply_saved(&mut self.attributes, saved)
            .expect("saved attributes decoded against the player's own live map");
    }
    /// `Player.readAdditionalSaveData`: the movement speed's base is the abilities' walking speed.
    pub fn set_walking_speed_base(&mut self, speed: f32) {
        let handle = self
            .attributes
            .get_instance(Some(self.walking_speed_attribute.clone()))
            .expect("attribute key from the player's supplier")
            .expect("movement speed bound at resource load");
        self.attributes
            .edit(&handle, |value, observer| {
                value.set_base_value(f64::from(speed), observer)
            })
            .expect("movement speed instance from this body");
    }
    pub fn set_sprinting(&mut self, sprinting: bool) -> Result<()> {
        self.sprinting = sprinting;
        self.set_sprint_modifier(sprinting)
    }
    /// The movement speed's `minecraft:sprinting` modifier alone, the flag left as it is:
    /// `ClientPacketListener.handleUpdateAttributes` takes the server's modifiers as sent, so a
    /// client can sprint without it.
    pub fn set_sprint_modifier(&mut self, sprinting: bool) -> Result<()> {
        let key = self
            .attributes
            .key("minecraft:movement_speed")
            .ok_or("missing movement speed")?;
        let handle = self
            .attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?
            .ok_or("player has no movement speed")?;
        let modifier = Modifier::new(
            "minecraft:sprinting",
            f64::from(0.3_f32),
            Operation::AddMultipliedTotal,
        )?;
        self.attributes
            .edit(&handle, |value, observer| {
                value.remove(modifier.id(), observer)?;
                if sprinting {
                    value.add_transient(modifier, observer)?;
                }
                Ok(())
            })
            .map_err(attribute_error)?;
        Ok(())
    }
    /// Whether the movement speed has the `minecraft:sprinting` modifier.
    pub fn has_sprint_modifier(&self) -> bool {
        let Some(key) = self.attributes.key("minecraft:movement_speed") else {
            return false;
        };
        self.attributes
            .lookup(Some(&key))
            .and_then(|h| self.attributes.instance(&h).ok())
            .is_some_and(|i| {
                i.modifiers()
                    .iter()
                    .any(|m| m.id() == "minecraft:sprinting")
            })
    }
    /// Local input sprint phase (`LocalPlayer.aiStep`'s sprint decisions).
    /// Vehicle bindings remain separate; hunger, flight, water, collision, the
    /// item in use and blindness use this actor's actual state.
    pub fn sprint_input_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        self.sprint_input_tick_with_window(keys, 7)
    }
    /// The same phase with Java's `Options.sprintWindow` value.
    pub fn sprint_input_tick_with_window(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
    ) -> Result<()> {
        let conditions = self.sprint_conditions();
        self.run_sprint_tick(keys, conditions, sprint_window)
    }
    /// The same phase for a passenger: `LocalPlayer.isSprintingPossible` asks the
    /// vehicle's `canSprint` and this client's authority there, not food.
    pub fn sprint_input_tick_riding(
        &mut self,
        keys: crate::sprint::Keys,
        sprint_window: i32,
        vehicle_can_sprint: bool,
        vehicle_local: bool,
    ) -> Result<()> {
        let conditions = crate::sprint::Conditions {
            passenger: true,
            vehicle_can_sprint,
            vehicle_local,
            ..self.sprint_conditions()
        };
        self.run_sprint_tick(keys, conditions, sprint_window)
    }
    pub fn sprint_conditions(&self) -> crate::sprint::Conditions {
        crate::sprint::Conditions {
            sprinting: self.sprinting,
            mobility_restricted: self.mobility_restricted,
            enough_food: self.health.food.has_enough_food(),
            may_fly: self.may_fly,
            flying: self.flying,
            // Entity.isInShallowWater.
            shallow_water: self.fluids.was_touching_water && !self.is_under_water(),
            fall_flying: self.fall_flying,
            on_ground: self.ground.on_ground,
            horizontal_collision: self.collision.horizontal,
            minor_horizontal_collision: self.collision.minor,
            slow_item: self.item_use_slows_sprint,
            moving_slowly: self.moving_slowly(),
            in_water: self.fluids.was_touching_water,
            under_water: self.is_under_water(),
            swimming: self.swimming,
            ..Default::default()
        }
    }
    fn run_sprint_tick(
        &mut self,
        keys: crate::sprint::Keys,
        conditions: crate::sprint::Conditions,
        sprint_window: i32,
    ) -> Result<()> {
        // The sprint setter edits attributes and flags, independent of local
        // keyboard history. Retain the input prefix even if that setter fails.
        let mut state = self.sprint_input;
        let result = state.tick(keys, conditions, sprint_window, |value| {
            self.set_sprinting(value)
        });
        self.sprint_input = state;
        result
    }
    fn remove_frost(&mut self) -> Result<()> {
        let key = self
            .attributes
            .key("minecraft:movement_speed")
            .ok_or("missing movement speed")?;
        // Native removeFrost obtains the instance even when no modifier exists.
        // Pure value lookup would miss lazy creation and its pending updates.
        if let Some(handle) = self
            .attributes
            .get_instance(Some(key))
            .map_err(attribute_error)?
        {
            self.attributes
                .edit(&handle, |value, observer| {
                    value.remove("minecraft:powder_snow", observer)
                })
                .map_err(attribute_error)?;
        }
        Ok(())
    }
}

/// Which `Entity.applyEffectsFromBlocks` a sweep of the moves stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockPass {
    /// The window's own player, which moves itself.
    Client,
    /// A server's player: the damage and the freezing its client's moves cause.
    ServerDamage,
    /// A server's player, before its landing is checked: only the fall reset
    /// of `makeStuckInBlock`.
    ServerStuck,
}

pub struct MotionWorld<'p, 'w, 'r> {
    /// Entity boxes selected by the host for this player's collision queries.
    pub entities: &'w [Aabb],
    pub player: &'p mut PlayerMotion,
    pub scene: &'w mut World,
    /// The server's game time this tick.
    pub game_time: i64,
    /// The server's game rules and difficulty the player's health reads.
    pub health_rules: crate::world::HealthRules,
    pub assets: &'r Assets,
    pub collision_binding: &'w BlockCollisionRegistry<'r>,
    pub resources: &'w MotionResources,
    /// The owning world's frozen damage registry and reloadable tags.
    pub health: &'w crate::health::HealthResources,
    /// Authoritative merged tags, absent on client prediction.
    pub tag_items: Option<&'w crate::items::Items>,
    /// The owning world's damage-type tags: the damage a hit of this tick takes reads them.
    pub damage_tags: &'w sunrise_game_data::tags::TagGeneration,
    /// What the motion value hooks are given: the side that owns this player's
    /// tick builds it (server, or the client for its own prediction and replay).
    pub loop_context: &'w LoopContext,
    /// The side's level data beyond blocks: weather, features, tags and block entities.
    pub side: &'w dyn SideLevel,
    /// The native damage hooks the hits of this player's tick run (the game's).
    pub damage_hooks: &'w crate::health::DamageHooks,
    /// The cached block parser table, when available to level hooks.
    pub block_registries: Option<&'w crate::command::args::Registries>,
}

/// A player landing interrupted `Entity.move`, before restitution or auto-jump.
pub struct PlayerMovePause {
    pub landing: crate::landing::PlayerLandingPause,
    pub movement: PlayerMoveTail,
}

pub struct PlayerMoveTail {
    movement: entity_move::MoveTail,
    auto_jump_from: Option<Vec3>,
}

impl PlayerMoveTail {
    pub fn finish(self, world: &mut MotionWorld<'_, '_, '_>) -> Result<()> {
        self.movement.finish(world)?;
        if let Some(before) = self.auto_jump_from {
            world.auto_jump_after_move(before)?;
        }
        Ok(())
    }
}

enum TickInput {
    Living([f32; 3]),
    PreparedLocal { direction: [f32; 2], jumping: bool },
}
fn player_collision_identity(player: &PlayerMotion) -> EntityIdentity {
    EntityIdentity(u64::from(player.entity_id as u32))
}

/// The context of a live player at its feet, holding its current main hand, as
/// `CollisionContext.of(player)`. Block parts see the same identity as in `as_mover`.
pub fn player_context(
    entity_id: u32,
    feet_y: f64,
    descending: bool,
    held: Option<&str>,
) -> CollisionContext<'_> {
    CollisionContext::for_entity(
        CollisionEntity {
            identity: EntityIdentity(u64::from(entity_id)),
            kind: sunrise_world::collision_context::EntityContextKind::Player,
            y: feet_y,
            descending,
            main_hand: Some(held.map_or(CollisionItem::EMPTY, |item| CollisionItem {
                item,
                count: 1,
            })),
        },
        false,
    )
}
impl MovementEmissionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type State = BlockStateId;
    #[inline]
    fn distances(&self) -> MovementDistances {
        self.player.steps
    }
    #[inline]
    fn set_movement_distance(&mut self, value: f32) {
        self.player.steps.movement = value;
    }
    #[inline]
    fn set_flight_distance(&mut self, value: f32) {
        self.player.steps.flight = value;
    }
    #[inline]
    fn set_next_step(&mut self, value: f32) {
        self.player.steps.next_step = value;
    }
    #[inline]
    fn on_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::ON_SUPPORT_OFFSET)
    }
    #[inline]
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(self.block(p))
    }
    #[inline]
    fn is_air(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(matches!(
            name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        ))
    }
    #[inline]
    fn climbable_tag(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(self.resources.climbable.contains(name))
    }
    #[inline]
    fn is_powder_snow(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(name == "minecraft:powder_snow")
    }
    #[inline]
    fn on_ground(&mut self) -> Result<bool> {
        Ok(self.player.ground.on_ground)
    }
    #[inline]
    fn crouching(&mut self) -> Result<bool> {
        Ok(self.player.pose == crate::pose::Pose::Crouching)
    }
    #[inline]
    fn on_rails(&mut self) -> Result<bool> {
        Ok(false)
    }
    #[inline]
    fn swimming(&mut self) -> Result<bool> {
        Ok(self.player.swimming)
    }
    #[inline]
    fn in_water(&mut self) -> Result<bool> {
        Ok(self.player.fluids.was_touching_water)
    }
    /// `Player.playStepSound`: in water a swim sound, then the step muffled;
    /// on land the step of an inside-sound block above the floor, or of a
    /// combination block above it with the floor's step muffled.
    #[inline]
    fn walking_step_sound(&mut self, position: BlockPos, state: BlockStateId) -> Result<()> {
        let muffled = self.player.fluids.was_touching_water;
        let mut stepped = false;
        if muffled {
            self.water_swim_sound()?;
        } else {
            // Entity.getPrimaryStepSoundBlockPos.
            let above = BlockPos {
                y: position.y + 1,
                ..position
            };
            let above_state = self.block(above);
            let name = &self
                .assets
                .registry
                .state(above_state)
                .ok_or("missing scene state")?
                .name;
            let combination = self.resources.combination_step_sound.contains(name);
            if combination || self.resources.inside_step_sound.contains(name) {
                self.player.events.push(MotionEvent::Emission {
                    position: above,
                    state: above_state,
                    muffled: false,
                });
                if combination {
                    // Entity.playCombinationStepSounds.
                    self.player.events.push(MotionEvent::Emission {
                        position,
                        state,
                        muffled: true,
                    });
                }
                stepped = true;
            }
        }
        if !stepped {
            self.player.events.push(MotionEvent::Emission {
                position,
                state,
                muffled,
            });
        }
        // Entity.walkingStepSound: the amethyst chime after the step, by the
        // floor's state even when the step sound was the block above's.
        let name = &self
            .assets
            .registry
            .state(state)
            .ok_or("missing scene state")?
            .name;
        let tick = self.player.health.tick_count;
        if self.resources.crystal_sound.contains(name)
            && tick >= self.player.last_crystal_sound_play_tick + 20
        {
            // Entity.playAmethystStepSound draws the player's own random.
            let elapsed = f64::from(tick - self.player.last_crystal_sound_play_tick);
            let decay = sunrise_core::jmath::pow(0.997, elapsed) as f32;
            let decayed = self.player.crystal_sound_intensity * decay;
            let intensity = 1.0_f32.min(decayed + 0.07);
            self.player.crystal_sound_intensity = intensity;
            let pitch = 0.5 + intensity * self.player.random.next_float() * 1.2;
            let volume = 0.1 + intensity * 1.2;
            self.player
                .events
                .push(MotionEvent::Chime { volume, pitch });
            self.player.last_crystal_sound_play_tick = tick;
        }
        Ok(())
    }
    #[inline]
    fn step_event(&mut self, _: BlockStateId) -> Result<()> {
        Ok(())
    }
    #[inline]
    fn next_step(&mut self) -> Result<f32> {
        Ok(self.player.steps.next_step())
    }
    /// `Entity.waterSwimSound` and `playSwimSound`, drawn from the player's own random.
    #[inline]
    fn water_swim_sound(&mut self) -> Result<()> {
        let v = self.player.velocity;
        let volume = 1.0_f32.min(
            (v.x * v.x * f64::from(0.2_f32) + v.y * v.y + v.z * v.z * f64::from(0.2_f32)).sqrt()
                as f32
                * 0.35,
        );
        let random = &mut self.player.random;
        let pitch = 1.0 + (random.next_float() - random.next_float()) * 0.4;
        self.player.events.push(MotionEvent::Swim { volume, pitch });
        Ok(())
    }
    #[inline]
    fn entity_event(&mut self, _: MovementEvent) -> Result<()> {
        Ok(())
    }
    #[inline]
    fn flapping(&mut self) -> Result<bool> {
        Ok(false)
    }
    #[inline]
    fn on_flap(&mut self) -> Result<()> {
        Ok(())
    }
    /// `Player.getMovementEmission`: nothing while flying or sneaking on
    /// the ground.
    #[inline]
    fn movement_emission(&mut self) -> Result<MovementEmission> {
        let discreet = self.player.ground.on_ground && self.player.shift_key_down;
        Ok(if self.player.flying || discreet {
            MovementEmission::None
        } else {
            MovementEmission::All
        })
    }
}
impl RestitutionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    #[inline]
    fn suppressing_bounce(&mut self) -> Result<bool> {
        Ok(self.player.shift_key_down)
    }
    #[inline]
    fn entity_bounciness(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:bounciness")
    }
    #[inline]
    fn velocity(&mut self) -> Result<Vec3> {
        Ok(self.player.velocity)
    }
    #[inline]
    fn effective_gravity(&mut self) -> Result<f64> {
        living_motion::effective_gravity(self)
    }
    #[inline]
    fn block_suppresses_bounce(&mut self, state: BlockStateId) -> Result<bool> {
        Ok(self.resources.blocks.get(state)?.suppresses_bounce)
    }
    #[inline]
    fn block_bounce_restitution(&mut self, state: BlockStateId, position: BlockPos) -> Result<f32> {
        self.part_bounce_restitution(state, position)
    }
    #[inline]
    fn air_drag(&mut self) -> Result<f32> {
        living_motion::air_drag(self)
    }
    #[inline]
    fn movement_support_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::MOVEMENT_SUPPORT_OFFSET)
    }
    #[inline]
    fn bounce_on(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
        movement: Vec3,
    ) -> Result<Vec3> {
        self.player.events.push(MotionEvent::Bounce {
            state,
            position,
            fall_distance,
        });
        self.resources
            .landing
            .bounce_on(
                self,
                state,
                position,
                sunrise_world::block_landing::LandingEntityKind::Player,
            )
            .map_err(|e| e.to_string())?;
        Ok(crate::block_contact::bounce(
            &mut crate::health::DamageLevel::of(
                &mut *self.scene,
                self.game_time,
                self.assets.registry,
                self.tag_items,
                self.block_registries,
                self.damage_hooks,
                self.damage_tags,
                &crate::mobs::EmptyRides,
            ),
            crate::block_contact::Contact {
                entity: self.player.entity_id,
                kind: "minecraft:player",
                state,
                position,
            },
            fall_distance,
            movement,
        ))
    }
    #[inline]
    fn bounce_event(&mut self) -> Result<()> {
        Ok(())
    }
    #[inline]
    fn mark_position_for_sync(&mut self) {
        self.player.sync.insert(SyncBits::POSITION);
    }
    #[inline]
    fn set_velocity(&mut self, value: Vec3) -> Result<()> {
        self.player.set_velocity(value);
        Ok(())
    }
}
impl MotionWorld<'_, '_, '_> {
    /// Finish the live client tick with the fluid and sprint decisions already applied.
    #[sunrise_mod_api_macros::replaceable]
    pub fn finish_local_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        self.finish_local_tick_body(keys)
    }

    /// `LocalPlayer.move`: the move, then `updateAutoJump` with the float
    /// horizontal displacement. The gate is this invocation's (#2414), armed
    /// here before the move's own handling, no-physics included.
    ///
    /// Every travel branch hands a player's own move here, after input, jumping
    /// and friction and before collision, so a native mod takes the move through
    /// `[[native.mixin]]` where a Java mod mixes into `LocalPlayer.move` or
    /// `Entity.move(SELF, …)`. It runs for the client's prediction of its own
    /// player and for a server's player: a row tells them apart by
    /// `self.loop_context.side()`.
    #[sunrise_mod_api_macros::replaceable]
    pub fn move_self(&mut self, gate: &mut MoveGate, movement: Vec3) -> Result<()> {
        self.move_ordinary(gate, MoverType::SelfMovement, movement, true, false)
            .map(|_| ())
    }
}

impl MotionWorld<'_, '_, '_> {
    /// The moving player, as the motion value and heal hooks lend it: the attributes and floats
    /// this tick holds, the effects and stacks of the side that ticks it.
    /// `reads` asks this tick's side ([`SideLevel::hit_reads`]).
    fn player_lend<'a>(
        &'a self,
        reads: &'a dyn Fn() -> Option<crate::health::HitReads<'a>>,
    ) -> LivingLend<'a> {
        LivingLend::player(
            self.player.entity_id,
            &self.player.attributes,
            &self.player.health.data,
            self.player.health.ids,
            reads,
        )
    }
}
impl LivingMotionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    #[inline]
    fn velocity(&self) -> Vec3 {
        self.player.velocity
    }
    #[inline]
    fn set_velocity(&mut self, v: Vec3) -> Result<()> {
        self.player.set_velocity(v);
        Ok(())
    }
    #[inline]
    fn adjust_jump_power(&mut self, mut power: f32) -> f32 {
        let side = self.side;
        let reads = || side.hit_reads();
        let living = self.player_lend(&reads);
        native_living_jump_power(self.loop_context, living, &mut power);
        power
    }
    #[inline]
    fn jump_strength(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:jump_strength")
    }
    #[inline]
    fn block_jump_factor(&mut self) -> Result<f32> {
        let location = self.location();
        let context = self.loop_context;
        Ok(movement_support::block_jump_factor(
            &mut RegistryMovementWorld {
                properties: &self.resources.blocks,
                world: self,
                edits: &ModBlockFactors(context),
            },
            location,
        )?)
    }
    #[inline]
    fn has_jump_boost(&mut self) -> Result<bool> {
        Ok(self.player.status.jump_boost.is_some())
    }
    #[inline]
    fn jump_boost_amplifier(&mut self) -> Result<i32> {
        self.player
            .status
            .jump_boost
            .ok_or_else(|| "absent jump boost".into())
    }
    #[inline]
    fn sprinting(&mut self) -> Result<bool> {
        Ok(self.player.sprinting)
    }
    #[inline]
    fn yaw(&mut self) -> Result<f32> {
        Ok(self.player.yaw)
    }
    #[inline]
    fn mark_needs_sync(&mut self) {
        self.player.sync.insert(SyncBits::NEEDS);
    }
    #[inline]
    fn no_gravity(&mut self) -> Result<bool> {
        Ok(false)
    }
    #[inline]
    fn gravity_attribute(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:gravity")
    }
    #[inline]
    fn has_slow_falling(&mut self) -> Result<bool> {
        Ok(self.player.status.slow_falling)
    }
    #[inline]
    fn controlling_passenger_is_player(&mut self) -> Result<bool> {
        Ok(false)
    }
    #[inline]
    fn speed(&mut self) -> Result<f32> {
        Ok(self.player.attribute("minecraft:movement_speed")? as f32)
    }
    #[inline]
    fn omnidirectional_air_mover(&mut self) -> Result<bool> {
        Ok(false)
    }
    #[inline]
    fn air_drag_modifier(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:air_drag_modifier")
    }
}

/// `LocalPlayer.isHorizontalCollisionMinor` for the input `[xxa, zza]`.
fn horizontal_collision_minor(yaw: f32, input: [f32; 2], movement: Vec3) -> bool {
    let rad = yaw * (std::f32::consts::PI / 180.0);
    let sin = f64::from(sunrise_core::geometry::trig::sin(f64::from(rad)));
    let cos = f64::from(sunrise_core::geometry::trig::cos(f64::from(rad)));
    let (xxa, zza) = (f64::from(input[0]), f64::from(input[1]));
    let global_x = xxa * cos - zza * sin;
    let global_z = zza * cos + xxa * sin;
    let a_len = global_x * global_x + global_z * global_z;
    let m_len = movement.x * movement.x + movement.z * movement.z;
    if a_len < f64::from(1.0e-5_f32) || m_len < f64::from(1.0e-5_f32) {
        return false;
    }
    let dot = global_x * movement.x + global_z * movement.z;
    sunrise_core::jmath::acos(dot / (a_len * m_len).sqrt()) < f64::from(0.13962634_f32)
}

/// `LivingEntity.updateFallFlyingMovement`: pure glide velocity shared by
/// player travel and authoritative Mob travel. No collision, state or RNG work.
pub(crate) fn fall_flying_movement(v: Vec3, pitch: f32, yaw: f32, gravity: f64) -> Vec3 {
    // getLookAngle and the lean use Mth's sine table and float degrees,
    // the lift Math.cos of the widened lean.
    let look = sunrise_world::view_direction::view_vector(pitch, yaw);
    let lean = pitch * trig::DEG_TO_RAD;
    let look_h = (look.x * look.x + look.z * look.z).sqrt();
    let move_h = (v.x * v.x + v.z * v.z).sqrt();
    let lift = sunrise_core::jmath::cos(f64::from(lean)).powi(2);
    let mut m = Vec3::new(v.x, v.y + gravity * (-1.0 + lift * 0.75), v.z);
    if m.y < 0.0 && look_h > 0.0 {
        let convert = m.y * -0.1 * lift;
        m = Vec3::new(
            m.x + look.x * convert / look_h,
            m.y + convert,
            m.z + look.z * convert / look_h,
        );
    }
    if lean < 0.0 && look_h > 0.0 {
        let convert = move_h * f64::from(-trig::sin(f64::from(lean))) * 0.04;
        m = Vec3::new(
            m.x - look.x * convert / look_h,
            m.y + convert * 3.2,
            m.z - look.z * convert / look_h,
        );
    }
    if look_h > 0.0 {
        m = Vec3::new(
            m.x + (look.x / look_h * move_h - m.x) * 0.1,
            m.y,
            m.z + (look.z / look_h * move_h - m.z) * 0.1,
        );
    }
    // multiply(0.99F, 0.98F, 0.99F): the float factors widened.
    Vec3::new(
        m.x * f64::from(0.99_f32),
        m.y * f64::from(0.98_f32),
        m.z * f64::from(0.99_f32),
    )
}

/// The block factors an entity reads for a kind that keeps no motion world of its own (mobs,
/// boats, minecarts): the block at `position`, else the one below it, through the same port the
/// player's move uses, with the `block_jump_factor` and `block_speed_factor` parts applied.
struct WorldBlocks<'a>(&'a World);
impl MovementBlockProvider for WorldBlocks<'_> {
    type Error = ();
    fn movement_block_state(&mut self, p: BlockPos) -> std::result::Result<BlockStateId, ()> {
        Ok(self.0.block(p.x, p.y, p.z))
    }
}

fn block_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
    read: impl FnOnce(
        &mut RegistryMovementWorld<'_, WorldBlocks<'_>>,
        movement_support::MovementLocation,
    ) -> std::result::Result<f32, MovementBlockError<()>>,
) -> f32 {
    let location = movement_support::MovementLocation {
        position,
        block_position: BlockPos::new(
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ),
        supporting_block,
    };
    let mut view = WorldBlocks(world);
    read(
        &mut RegistryMovementWorld {
            properties,
            world: &mut view,
            edits: &ModBlockFactors(context),
        },
        location,
    )
    .unwrap_or(1.0)
}

/// `Entity.getBlockSpeedFactor` for a kind that keeps no motion world of its own.
pub fn block_speed_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
) -> f32 {
    block_factor_at(
        world,
        properties,
        context,
        position,
        supporting_block,
        |blocks, location| movement_support::block_speed_factor(blocks, location),
    )
}

/// `Entity.getBlockJumpFactor` for a kind that keeps no motion world of its own.
pub fn block_jump_factor_at(
    world: &World,
    properties: &BoundMovementProperties,
    context: &LoopContext,
    position: Vec3,
    supporting_block: Option<BlockPos>,
) -> f32 {
    block_factor_at(
        world,
        properties,
        context,
        position,
        supporting_block,
        |blocks, location| movement_support::block_jump_factor(blocks, location),
    )
}
/// `Entity.getOnPos(float)` with the world's bound fence and wall tags.
pub fn block_support_at(
    world: &World,
    properties: Option<&BoundMovementProperties>,
    position: Vec3,
    supporting_block: Option<BlockPos>,
    offset: f32,
) -> BlockPos {
    if let Some(properties) = properties
        && let Ok(pos) = movement_support::support_position(
            &mut RegistryMovementWorld {
                properties,
                edits: &NoFactorEdits,
                world: &mut WorldBlocks(world),
            },
            position,
            supporting_block,
            offset,
        )
    {
        return pos;
    }
    // Standalone fixtures may not have bound fence/wall tags.
    let y = (position.y - f64::from(offset)).floor() as i32;
    supporting_block.map_or_else(
        || BlockPos::new(position.x.floor() as i32, y, position.z.floor() as i32),
        |support| BlockPos::new(support.x, y, support.z),
    )
}

/// The player's `Entity.checkInsideBlocks` moments on the shared walk: the
/// per-block effects keep their existing code, the powder snow queues the
/// collector's FREEZE and EXTINGUISH where the hand-written group flush was, and
/// the part's contact fires mid-walk with its writes staged.
/// An interrupted server block walk, holding no borrow of the acting body or its level.
pub struct PlayerBlockWalk {
    pass: BlockPass,
    movements: Vec<sunrise_world::entity_move::MovementRecord>,
    sweep: crate::block_contact::MovementSweep,
    // LOOKUP
    visited: crate::fast_hash::FxHashSet<i64>,
    effects: mod_api::InsideEffects,
}

impl PlayerBlockWalk {
    fn run(&mut self, world: &mut MotionWorld<'_, '_, '_>, pause: bool) -> Result<bool> {
        let mut inside = PlayerInside {
            m: world,
            pass: self.pass,
        };
        self.sweep.run(
            &mut inside,
            &self.movements,
            &mut self.visited,
            &mut self.effects,
            |inside| pause && inside.m.hit_needs_owner(),
        )
    }
}

struct PlayerInside<'a, 'p, 'w, 'r> {
    m: &'a mut MotionWorld<'p, 'w, 'r>,
    pass: BlockPass,
}

impl PlayerInside<'_, '_, '_, '_> {
    /// The client's own player moves itself: the passes a server walks for it
    /// apply the damage and the freezing only.
    fn damage_only(&self) -> bool {
        self.pass != BlockPass::Client
    }
}

/// Hostless backing for [`mod_api::InsideEntityView`] used only on client prediction
/// and standalone motion tests without a live `Game`. Server turns flush through
/// `Game::flush_player_inside` with a live level loan.
struct PlayerInsideAccess<'a, 'p, 'w, 'r> {
    m: &'a mut MotionWorld<'p, 'w, 'r>,
    error: Option<Box<dyn std::error::Error>>,
}

impl PlayerInsideAccess<'_, '_, '_, '_> {
    fn in_loaded_world(&self, pos: [i32; 3]) -> bool {
        let layout = self.m.scene.layout();
        pos[1] >= layout.min_y()
            && pos[1] < layout.max_y()
            && self
                .m
                .scene
                .chunks
                .contains_key(&(pos[0] >> 4, pos[2] >> 4))
    }

    fn current_block(&self, pos: [i32; 3]) -> Option<BlockStateId> {
        if !self.in_loaded_world(pos) {
            return None;
        }
        Some(self.m.scene.block(pos[0], pos[1], pos[2]))
    }
}

impl mod_api::InsideEntityAccess for PlayerInsideAccess<'_, '_, '_, '_> {
    fn id(&self) -> u32 {
        self.m.player.entity_id as u32
    }

    fn kind(&self) -> &str {
        "minecraft:player"
    }

    fn is_alive(&self) -> bool {
        !self.m.player.health.dead_or_dying()
    }

    fn position(&self) -> [f64; 3] {
        [
            self.m.player.position.x,
            self.m.player.position.y,
            self.m.player.position.z,
        ]
    }

    fn bounding_box(&self) -> [[f64; 3]; 2] {
        let b = self.m.player.bounds();
        let (lo, hi) = (b.min_position(), b.max_position());
        [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
    }

    fn delta_movement(&self) -> [f64; 3] {
        [
            self.m.player.velocity.x,
            self.m.player.velocity.y,
            self.m.player.velocity.z,
        ]
    }

    fn fire_ticks(&self) -> i32 {
        self.m.player.fire_ticks
    }

    fn is_on_fire(&self) -> bool {
        self.m.player.is_on_fire()
    }

    fn fall_distance(&self) -> f64 {
        self.m.player.fall_distance
    }

    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        self.current_block(pos)
            .and_then(crate::block_contact::state_to_api)
    }

    fn push(&mut self, delta: [f64; 3]) -> bool {
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.m.player.velocity = self
            .m
            .player
            .velocity
            .add_vector(Vec3::new(delta[0], delta[1], delta[2]));
        true
    }

    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.m.player.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        true
    }

    fn make_stuck_in_block(&mut self, speed_multiplier: [f64; 3]) -> bool {
        if !speed_multiplier.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.m.make_stuck_in_block(Vec3::new(
            speed_multiplier[0],
            speed_multiplier[1],
            speed_multiplier[2],
        ));
        true
    }

    fn reset_fall_distance(&mut self) {
        self.m.player.fall_distance = 0.0;
    }

    fn set_remaining_fire_ticks(&mut self, ticks: i32) {
        self.m.player.set_remaining_fire_ticks(ticks);
    }

    fn add_effect(&mut self, _effect: mod_api::EffectKey, _duration: i32, _amplifier: u8) -> bool {
        false
    }

    fn hurt_with_source(
        &mut self,
        damage_type: &str,
        amount: f32,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
    ) -> bool {
        if !amount.is_finite() || amount < 0.0 || direct.is_some() || causing.is_some() {
            return false;
        }
        if crate::health::resolve_damage_kind(Some(&self.m.health.damage), damage_type).is_none() {
            return false;
        }
        if self.m.player.invulnerable || self.m.player.spectator {
            return false;
        }
        let id = self.m.health.damage.id(damage_type).or_else(|| {
            (!damage_type.contains(':'))
                .then(|| format!("minecraft:{damage_type}"))
                .and_then(|full| self.m.health.damage.id(&full))
        });
        let Some(id) = id else {
            return false;
        };
        let rules = self.m.health_rules;
        match self.m.player.hurt(
            &mut crate::health::DamageLevel::of(
                self.m.scene,
                self.m.game_time,
                self.m.assets.registry,
                self.m.tag_items,
                self.m.block_registries,
                self.m.damage_hooks,
                self.m.damage_tags,
                &crate::mobs::EmptyRides,
            )
            .with_player_equipment(self.m.side.player_equipment()),
            self.m.health,
            rules,
            id,
            amount,
        ) {
            Ok(hurt) => hurt,
            Err(err) => {
                if self.error.is_none() {
                    self.error = Some(err);
                }
                false
            }
        }
    }

    fn set_block(&mut self, _pos: [i32; 3], _state: mod_api::BlockState) -> bool {
        false
    }

    fn destroy_block(&mut self, _pos: [i32; 3], _drop: bool) -> bool {
        false
    }

    fn apply_effect(&mut self, effect: mod_api::InsideEffect) {
        match effect {
            mod_api::InsideEffect::Freeze => {
                self.m.player.in_powder_snow = true;
                if self.m.player.can_freeze() {
                    self.m.player.ticks_frozen = (self.m.player.ticks_frozen + 1)
                        .min(PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
                }
            }
            mod_api::InsideEffect::ClearFreeze => {
                self.m.player.ticks_frozen = 0;
            }
            mod_api::InsideEffect::FireIgnite => {
                self.m.player.fire_ignite_contact();
            }
            mod_api::InsideEffect::LavaIgnite => {
                if !self.m.player.mod_fire_immune
                    && let Err(err) = self.m.player.ignite_for_ticks(300)
                    && self.error.is_none()
                {
                    self.error = Some(err);
                }
            }
            mod_api::InsideEffect::Extinguish => {
                self.m.player.fire_ticks = self.m.player.fire_ticks.min(0);
            }
        }
    }

    fn apply_builtin(&mut self, action: mod_api::__private::BuiltinInsideAction) {
        match action {
            mod_api::__private::BuiltinInsideAction::PowderSnowMelt(pos) => {
                if self.m.player.is_on_fire() && !self.m.player.spectator {
                    self.m.player.events.push(MotionEvent::PowderSnowMelt {
                        pos: BlockPos::new(pos[0], pos[1], pos[2]),
                    });
                }
            }
            mod_api::__private::BuiltinInsideAction::LayeredCauldronExtinguish { pos, .. } => {
                if self.m.player.is_on_fire() && !self.m.player.spectator {
                    self.m.player.events.push(MotionEvent::CauldronExtinguish {
                        pos: BlockPos::new(pos[0], pos[1], pos[2]),
                    });
                }
            }
            mod_api::__private::BuiltinInsideAction::FireHurt(damage) => {
                if let Err(err) = self.m.environment_hurt("minecraft:in_fire", damage)
                    && self.error.is_none()
                {
                    self.error = Some(err);
                }
            }
            mod_api::__private::BuiltinInsideAction::LavaHurt => {
                if !self.m.player.mod_fire_immune
                    && let Err(err) = self.m.environment_hurt("minecraft:lava", 4.0)
                    && self.error.is_none()
                {
                    self.error = Some(err);
                }
            }
        }
    }
}

impl crate::block_contact::InsideWalk for PlayerInside<'_, '_, '_, '_> {
    type Effects = mod_api::InsideEffects;
    type Error = Box<dyn std::error::Error>;
    fn bounds_at(&self, at: Vec3) -> Aabb {
        self.m.player.dimensions.bounds(at)
    }
    fn is_alive(&self) -> bool {
        !self.m.player.health.dead_or_dying()
    }
    fn block(&self, at: BlockPos) -> BlockStateId {
        self.m.scene.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        self.m.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    /// `getEntityInsideCollisionShape` for the player: the whole block but for
    /// powder snow (its own collision shape), the filled cauldrons (their content
    /// column), the end portals and tripwires Sunrise doesn't follow it into, and
    /// blocks inside the player's collision exclusions.
    fn inside_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
    ) -> crate::block_contact::InsideShape {
        use crate::block_contact::InsideShape;
        // A block a mod's collision exclusions reach is none to be inside (#3717).
        if self.m.player.collision_exclusions.spares(p) {
            return InsideShape::Empty;
        }
        let Some(definition) = self.m.assets.registry.state(state) else {
            return InsideShape::Full;
        };
        let name = definition.name.as_str();
        if matches!(name, "minecraft:end_portal" | "minecraft:tripwire") {
            return InsideShape::Empty;
        }
        let powder_snow = name == "minecraft:powder_snow";
        // A filled cauldron's content top in blocks: the lava's 15/16
        // (`LavaCauldronBlock.FILLED_SHAPE`), or a layered cauldron's
        // `getPixelContentHeight`, 6 + 3 per level (`FILLED_SHAPES`).
        let content_top = match name {
            "minecraft:lava_cauldron" => Some(15.0 / 16.0),
            "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
                let level = self
                    .m
                    .assets
                    .registry
                    .state(state)
                    .and_then(|s| s.properties.get("level"))
                    .and_then(|l| l.parse::<u8>().ok())
                    .unwrap_or(1);
                Some((6.0 + 3.0 * f64::from(level)) / 16.0)
            }
            _ => None,
        };
        if !(powder_snow || content_top.is_some()) {
            return InsideShape::Full;
        }
        // The powder snow's own collision shape (the whole block when it is
        // empty), or the cauldron's shape with its content on top.
        let context = self.m.context();
        let binding = self.m.collision_binding;
        let Ok(shape) =
            binding.collision_shape_with_context(&mut self.m.collisions(), state, p, &context)
        else {
            // A shape the query cannot answer is a block the walk cannot
            // test: not inside.
            return InsideShape::Empty;
        };
        if powder_snow && (shape.is_empty() || shape.boxes() == VoxelShape::block().boxes()) {
            return InsideShape::Full;
        }
        let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let mut boxes: Vec<_> = shape.moved(offset).boxes().to_vec();
        if let Some(top) = content_top {
            // The cauldron's shape or its content, `Block.column(12, 4, top)`.
            boxes.push(Aabb::new(
                Vec3::new(2.0 / 16.0, 4.0 / 16.0, 2.0 / 16.0).add_vector(offset),
                Vec3::new(14.0 / 16.0, top, 14.0 / 16.0).add_vector(offset),
            ));
        }
        InsideShape::Boxes(boxes)
    }
    fn entity_inside(
        &mut self,
        p: BlockPos,
        state: BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), Self::Error> {
        let Some(definition) = self.m.assets.registry.state(state) else {
            return Ok(());
        };
        let name = definition.name.as_str();
        // The server's early pass: only what `makeStuckInBlock` does there,
        // before the landing is checked. `server_stuck_in_blocks` keeps the
        // history for `server_block_damage`, so the part is NOT told here —
        // its one contact a tick, vanilla's `entityInside` count, comes from
        // the passes that follow.
        if self.pass == BlockPass::ServerStuck {
            let snow = name == "minecraft:powder_snow" && self.m.feet_in_powder_snow();
            if snow || matches!(name, "minecraft:cobweb" | "minecraft:sweet_berry_bush") {
                self.m.server_stuck_in_block();
            }
            return Ok(());
        }
        // The part's contact, mid-walk, where vanilla runs the block's own
        // `entityInside`; its writes join this step only when it answered.
        // Client and ServerDamage only: those passes each consume the moves
        // they walk, so no pass pair tells the part twice.
        self.m.mod_block_inside(state, p, precise, effects);
        // CactusBlock, CampfireBlock, BaseFireBlock and the cauldrons' entityInside
        // (`entity.hurt`, the fire and the fill level), and WitherRoseBlock's
        // server-side effect.
        crate::block_contact::queue_block_effects(effects, name, state, p);
        match name {
            "minecraft:cactus" => self.m.environment_hurt("minecraft:cactus", 1.0)?,
            "minecraft:wither_rose" => {
                self.m.player.events.push(MotionEvent::InsideWitherRose);
            }
            "minecraft:campfire" | "minecraft:soul_campfire" => {
                let lit = self
                    .m
                    .assets
                    .registry
                    .state(state)
                    .and_then(|s| s.properties.get("lit"))
                    .is_some_and(|v| v == "true");
                let damage = if name == "minecraft:campfire" {
                    1.0
                } else {
                    2.0
                };
                if lit {
                    self.m.environment_hurt("minecraft:campfire", damage)?;
                }
            }
            "minecraft:sweet_berry_bush" if self.damage_only() => {
                self.m.sweet_berry_bush_damage(state)?;
            }
            // HoneyBlock.entityInside: a server's player slides too, so its
            // fall distance resets (its client moves it).
            "minecraft:honey_block" => self.m.honey_block_inside(p)?,
            // PowderSnowBlock.entityInside's FREEZE, EXTINGUISH and runBefore(EXTINGUISH)
            // melt, queued into the shared collector so mod callbacks order against them.
            "minecraft:powder_snow" => {
                if self.damage_only() {
                    self.m.powder_snow_snowflake(p);
                } else {
                    self.m.powder_snow_inside(p)?;
                }
            }
            _ => {}
        }
        // ServerPlayer.onInsideBlock: the server's pass reports it too, as the
        // enter_block trigger is the server's to fire.
        self.m.player.events.push(MotionEvent::EnterBlock { state });
        if self.damage_only() {
            return Ok(());
        }
        match name {
            "minecraft:cobweb" => self.m.web_inside(),
            "minecraft:sweet_berry_bush" => self.m.sweet_berry_bush_inside(state)?,
            "minecraft:bubble_column" => self.m.bubble_column_inside(state, p, precise)?,
            "minecraft:nether_portal" => self
                .m
                .player
                .events
                .push(MotionEvent::InsidePortal { pos: p }),
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) static TEST_DAMAGE_TAGS: std::sync::LazyLock<sunrise_game_data::tags::TagGeneration> =
    std::sync::LazyLock::new(|| sunrise_entity_data::damage::test_generation(&[]));

#[cfg(test)]
pub(crate) static TEST_ITEMS: std::sync::LazyLock<crate::items::Items> =
    std::sync::LazyLock::new(crate::items::Items::empty);

#[cfg(test)]
mod tests {
    /// The glide's collision damage: a third of a block a tick lost is 0.0 and
    /// does nothing, more than that hurts, and a move a block stopped loses
    /// everything it had.
    #[test]
    fn a_glide_hurts_by_what_a_collision_took_off_its_speed() {
        assert_eq!(fly_into_wall_damage(0.5, 0.5), -3.0);
        assert_eq!(fly_into_wall_damage(0.3, 0.0), 0.0);
        assert!((fly_into_wall_damage(0.5, 0.1) - 1.0).abs() < 1e-5);
        assert!((fly_into_wall_damage(1.2, 0.0) - 9.0).abs() < 1e-5);
        assert!(fly_into_wall_damage(0.01, 0.0) < 0.0);
    }

    use super::environment::fly_into_wall_damage;
    use super::*;
    use sunrise_world::block_landing::{BlockLandingWorld, LandingDamage};

    /// `LocalPlayer.isHorizontalCollisionMinor`: sliding along a wall at a
    /// small angle to the input is minor; a sideways slide is not.
    #[test]
    fn horizontal_collision_minor_by_angle() {
        // Yaw 0 looks along +z; forward input.
        let fwd = [0.0, 1.0];
        assert!(horizontal_collision_minor(
            0.0,
            fwd,
            Vec3::new(0.02, 0.0, 0.2)
        ));
        assert!(!horizontal_collision_minor(
            0.0,
            fwd,
            Vec3::new(0.2, 0.0, 0.05)
        ));
        assert!(!horizontal_collision_minor(
            0.0,
            fwd,
            Vec3::new(0.0, 0.0, 0.0)
        ));
        assert!(!horizontal_collision_minor(
            0.0,
            [0.0, 0.0],
            Vec3::new(0.0, 0.0, 0.2)
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn a_glide_that_just_ended_moves_slowly_until_the_pose_changes() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped glide exit regression: prepared resources unavailable");
            return;
        };
        let resources = &v.motion;
        let mut p = PlayerMotion::new(resources, Vec3::ZERO);
        p.set_pose(crate::pose::Pose::FallFlying).unwrap();
        // Gliding: LivingEntity.isVisuallySwimming is false.
        p.fall_flying = true;
        assert!(!p.moving_slowly());
        // The glide ended, the pose not yet: visually crawling.
        p.fall_flying = false;
        assert!(p.moving_slowly());
        // Not in water (Entity.isVisuallyCrawling).
        p.fluids.was_touching_water = true;
        assert!(!p.moving_slowly());
        p.fluids.was_touching_water = false;
        p.set_pose(crate::pose::Pose::Standing).unwrap();
        assert!(!p.moving_slowly());
    }

    #[test]
    #[ignore = "daily"]
    fn sword_sweep_requires_charge_ground_and_slow_horizontal_movement() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped sword sweep regression: prepared resources unavailable");
            return;
        };
        let resources = &v.motion;
        let mut p = PlayerMotion::new(resources, Vec3::ZERO);
        p.ground.on_ground = true;
        p.speed = 0.1;
        assert!(p.is_sweep_attack(1.0, false, true));
        assert!(!p.is_sweep_attack(0.9, false, true));
        assert!(!p.is_sweep_attack(1.0, true, true));
        assert!(!p.is_sweep_attack(1.0, false, false));
        p.sprinting = true;
        assert!(!p.is_sweep_attack(1.0, false, true));
        p.sprinting = false;
        p.ground.on_ground = false;
        assert!(!p.is_sweep_attack(1.0, false, true));
        p.ground.on_ground = true;
        p.velocity = Vec3::new(0.2, 10.0, 0.0);
        assert!(p.is_sweep_attack(1.0, false, true));
        p.velocity.z = 0.2;
        assert!(!p.is_sweep_attack(1.0, false, true));
        p.velocity = Vec3::new(f64::from(p.speed) * 2.5, 0.0, 0.0);
        assert!(!p.is_sweep_attack(1.0, false, true));
    }

    #[test]
    #[ignore = "daily"]
    fn max_health_modifier_changes_clamp_health() {
        // #8573: LivingEntity.onAttributeUpdated clamps health to max_health
        // for every modifier change, with no explicit clamp call.
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped health clamp: prepared resources unavailable");
            return;
        };
        let resources = &v.motion;
        let mut p = PlayerMotion::new(resources, Vec3::ZERO);
        let boost = "minecraft:effect.health_boost";
        // Health boost I: +4 max health, and the hearts are filled.
        p.set_modifier("minecraft:max_health", boost, 4.0, "add_value", true)
            .unwrap();
        p.set_health(24.0, false).unwrap();
        // An unrelated attribute change leaves the boosted hearts alone.
        p.set_modifier("minecraft:armor", "minecraft:x", 2.0, "add_value", true)
            .unwrap();
        assert_eq!(p.health.health(), 24.0);
        p.set_modifier("minecraft:max_health", boost, 0.0, "add_value", false)
            .unwrap();
        assert_eq!(p.attribute("minecraft:max_health").unwrap(), 20.0);
        assert_eq!(p.health.health(), 20.0);
        // Below the maximum a lost modifier never raises or lowers health.
        p.set_modifier(
            "minecraft:max_health",
            "minecraft:gear",
            6.0,
            "add_value",
            true,
        )
        .unwrap();
        p.set_health(7.0, false).unwrap();
        p.set_modifier(
            "minecraft:max_health",
            "minecraft:gear",
            0.0,
            "add_value",
            false,
        )
        .unwrap();
        assert_eq!(p.health.health(), 7.0);
        // An equipment-style multiplier is covered the same way.
        p.set_modifier(
            "minecraft:max_health",
            "minecraft:gear",
            0.5,
            "add_multiplied_base",
            true,
        )
        .unwrap();
        p.set_health(30.0, false).unwrap();
        p.set_modifier(
            "minecraft:max_health",
            "minecraft:gear",
            0.0,
            "add_multiplied_base",
            false,
        )
        .unwrap();
        assert_eq!(p.health.health(), 20.0);
        // A remove-all/re-add batch keeps boosted hearts (unrelated effect).
        p.set_modifier("minecraft:max_health", boost, 4.0, "add_value", true)
            .unwrap();
        p.set_health(24.0, false).unwrap();
        p.set_modifier_unclamped("minecraft:max_health", boost, 0.0, "add_value", false)
            .unwrap();
        p.set_modifier_unclamped("minecraft:max_health", boost, 4.0, "add_value", true)
            .unwrap();
        p.clamp_health_to_max().unwrap();
        assert_eq!(p.health.health(), 24.0);
    }

    #[test]
    #[ignore = "daily"]
    fn attribute_bases_survive_a_save_and_reload() {
        // #4425: LivingEntity.addAdditionalSaveData writes AttributeMap.pack
        // and readAdditionalSaveData applies it (before the health).
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped attribute save: prepared resources unavailable");
            return;
        };
        let resources = &v.motion;
        let mut p = PlayerMotion::new(resources, Vec3::ZERO);
        let set_base = |p: &mut PlayerMotion, name: &str, v: f64| {
            let key = p.attributes.key(name).unwrap();
            let h = p.attributes.get_instance(Some(key)).unwrap().unwrap();
            p.attributes
                .edit(&h, |a, o| a.set_base_value(v, o))
                .unwrap();
        };
        set_base(&mut p, "minecraft:scale", 2.0);
        set_base(&mut p, "minecraft:max_health", 30.0);
        let key = p.attributes.key("minecraft:max_health").unwrap();
        let h = p.attributes.get_instance(Some(key)).unwrap().unwrap();
        let bonus = Modifier::new("test:bonus", 0.5, Operation::AddMultipliedBase).unwrap();
        p.attributes
            .edit(&h, |a, o| a.add_permanent(bonus, o))
            .unwrap();
        let mut level = crate::save::Level {
            health: 40.0,
            food: 20,
            saturation: 5.0,
            player_extra: Some(sunrise_core::nbt::Tag::compound([(
                "attributes",
                p.saved_attributes(),
            )])),
            ..Default::default()
        };
        // Through the player compound as the file holds it.
        let tag = level.player_tag(&Default::default());
        level = crate::save::Level::default();
        level.read_player(&tag);
        level.player_extra = Some(tag);
        let mut back = PlayerMotion::new(resources, Vec3::ZERO);
        let mut pending = true;
        back.load_saved_state_once(&mut pending, &level).unwrap();
        let base = |p: &mut PlayerMotion, name: &str| {
            let key = p.attributes.key(name).unwrap();
            p.attributes.value(Some(key), ValueKind::Base).unwrap()
        };
        assert_eq!(base(&mut back, "minecraft:scale"), 2.0);
        assert_eq!(base(&mut back, "minecraft:max_health"), 30.0);
        assert_eq!(back.attribute("minecraft:max_health").unwrap(), 45.0);
        assert_eq!(back.health.health(), 40.0);
    }

    /// `Player.jumpFromGround` calls `LivingEntity.jumpFromGround`, which ends with NeoForge's
    /// `LivingJumpEvent`: `living_jump` hears the player's jump once, with the motion it left.
    #[test]
    #[ignore = "daily"]
    fn a_player_jump_fires_living_jump_once_with_its_velocity() {
        use crate::native_client_hooks::test_hooks::{install, jumps, record_jumps};
        let v = crate::test_fixtures::vanilla().expect("prepared resources");
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(10.0, 100.0, 10.0));
        player.entity_id = 5;
        player.ground.on_ground = true;
        install();
        let _recording = record_jumps();
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            // The player fires on either side; a client one stays off the menu test's server count.
            loop_context: &crate::test_resources::loop_context(
                sunrise_world::native_load_context::LoopSide::Client,
            ),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .jump_from_ground()
        .unwrap();
        assert_eq!(jumps(), [(5, [0.0, f64::from(0.42_f32), 0.0])]);
    }

    #[test]
    #[ignore = "daily"]
    fn auto_jump_detects_collidable_entities() {
        let root = std::path::PathBuf::from(
            std::env::var_os("SUNRISE_TEST_RESOURCES").expect("SUNRISE_TEST_RESOURCES"),
        );
        let Some(v) = crate::test_fixtures::vanilla() else {
            panic!("no prepared resources at {}", root.display());
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(10.0, 100.0, 10.0));
        player.auto_jump_enabled = true;
        player.ground.on_ground = true;
        player.move_vector = [0.0, 1.0];
        let entities = [Aabb::new(
            Vec3::new(9.5, 100.0, 10.5),
            Vec3::new(10.5, 100.8, 11.5),
        )];
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &entities,
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .update_auto_jump(0.0, 0.1)
        .unwrap();
        assert_eq!(player.auto_jump_time, 1);
    }

    #[test]
    #[ignore = "daily"]
    fn player_stands_walks_sneaks_and_jumps_on_ghast() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let entities = [Aabb::new(
            Vec3::new(10.0, 80.0, 10.0),
            Vec3::new(14.0, 84.0, 14.0),
        )];
        let mut player = PlayerMotion::new(resources, Vec3::new(12.0, 84.0, 12.0));
        let mut tick = |player: &mut PlayerMotion, keys| {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &entities,
                player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(keys)
            .unwrap()
        };
        for _ in 0..20 {
            tick(&mut player, Default::default());
        }
        assert_eq!(player.position.y, 84.0);
        assert!(player.ground.on_ground);
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        for _ in 0..5 {
            tick(&mut player, forward);
        }
        assert!(player.position.z > 12.0);
        assert_eq!(player.position.y, 84.0);
        tick(
            &mut player,
            crate::sprint::Keys {
                jump: true,
                ..Default::default()
            },
        );
        assert!(player.position.y > 84.0);
        for _ in 0..30 {
            tick(&mut player, Default::default());
        }
        assert_eq!(player.position.y, 84.0);
        for _ in 0..80 {
            tick(
                &mut player,
                crate::sprint::Keys {
                    shift: true,
                    ..forward
                },
            );
        }
        assert_eq!(player.position.y, 84.0);
        assert!(player.position.z < 14.3);
        for _ in 0..30 {
            tick(&mut player, forward);
        }
        assert!(player.position.y < 84.0);
    }

    /// `MovingPistonBlock.getCollisionShape`: a block halfway through a push
    /// up is solid at its moving position, so a player lands on it.
    #[test]
    #[ignore = "daily"]
    fn a_player_lands_on_a_block_a_piston_is_moving() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let registry = assets.registry;
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        scene.set(20, 4, 20, moving).unwrap();
        scene.moving_pistons.push((
            [20, 4, 20],
            sunrise_world::piston_shape::MovingPistonState {
                moved_state: stone,
                direction: sunrise_core::geometry::Direction::Up,
                extending: true,
                source: false,
                progress: 0.5,
                previous_progress: 0.0,
            },
        ));
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 6.0, 20.5));
        for _ in 0..30 {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
        }
        assert!(player.ground.on_ground);
        assert_eq!(player.position.y, 4.5);
        // Once the block entity is gone, the moving_piston block has no shape.
        scene.moving_pistons.clear();
        for _ in 0..10 {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
        }
        assert_eq!(player.position.y, 4.0);
    }

    #[test]
    #[ignore = "daily"]
    fn a_lava_cauldron_burns_the_player_inside_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let cauldron = assets
            .registry
            .default_state("minecraft:lava_cauldron")
            .unwrap();
        scene.set(20, 4, 20, cauldron).unwrap();
        let mut tick = |player: &mut PlayerMotion| {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
        };
        // Standing on the cauldron's floor, in its lava.
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.25, 20.5));
        player.ticks_frozen = 40;
        tick(&mut player);
        assert!(player.health.health() < 20.0, "the lava must hurt");
        assert!(player.fire_ticks > 0, "the lava must ignite");
        assert_eq!(player.ticks_frozen, 0);
        // Beside it, nothing.
        let mut away = PlayerMotion::new(resources, Vec3::new(22.5, 4.0, 20.5));
        tick(&mut away);
        assert_eq!(away.health.health(), 20.0);
        assert!(away.fire_ticks <= 0);
    }

    #[test]
    #[ignore = "daily"]
    fn a_water_cauldron_puts_out_a_burning_player() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let water = assets
            .registry
            .resolve(&sunrise_world::chunk::BlockState {
                name: "minecraft:water_cauldron".into(),
                properties: [("level".to_owned(), "3".to_owned())].into(),
            })
            .unwrap();
        scene.set(20, 4, 20, water).unwrap();
        let mut tick = |player: &mut PlayerMotion| {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
        };
        let asks = |player: &PlayerMotion| {
            player
                .events
                .iter()
                .filter(|e| matches!(e, MotionEvent::CauldronExtinguish { .. }))
                .count()
        };
        // Burning, on the cauldron's floor in its water: put out, and the
        // server is asked to lower the water.
        let mut burning = PlayerMotion::new(resources, Vec3::new(20.5, 4.25, 20.5));
        burning.fire_ticks = 100;
        tick(&mut burning);
        assert!(burning.fire_ticks <= 0, "the water must put the fire out");
        assert_eq!(asks(&burning), 1);
        // Not burning: nothing to lower.
        let mut dry = PlayerMotion::new(resources, Vec3::new(20.5, 4.25, 20.5));
        tick(&mut dry);
        assert_eq!(asks(&dry), 0);
    }

    /// `PowderSnowBlock.entityInside`: a burning player in powder snow asks
    /// for the block to be destroyed, and EXTINGUISH puts the fire out.
    #[test]
    #[ignore = "daily"]
    fn a_burning_player_melts_powder_snow() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        scene.set(20, 4, 20, snow).unwrap();
        let mut run = |fire: i32| {
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
            player.fire_ticks = fire;
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
            player
        };
        let burning = run(100);
        assert!(burning.fire_ticks <= 0, "powder snow must put the fire out");
        assert!(
            burning
                .events
                .iter()
                .any(|e| matches!(e, MotionEvent::PowderSnowMelt { .. }))
        );
        let dry = run(-20);
        assert!(
            !dry.events
                .iter()
                .any(|e| matches!(e, MotionEvent::PowderSnowMelt { .. }))
        );
    }

    /// A server's player lands in a cobweb or a sweet berry bush after a long
    /// fall (#12382): `handleMovePlayer` moves it first, and the block's
    /// `makeStuckInBlock` forgets the fall before `doCheckFallDamage`, so it
    /// is not hurt. The same fall onto a block with nothing in it is hurt for
    /// floor(10 + 1.5 + 1e-6 - 3) = 8 (`LivingEntity.calculateFallDamage`); a
    /// flying player (whose own client never lands) is still hurt by a fall it
    /// carries, as `Player.makeStuckInBlock` ignores it.
    #[test]
    #[ignore = "daily"]
    fn a_server_player_landing_in_a_web_or_bush_takes_no_fall_damage() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let web = assets.registry.default_state("minecraft:cobweb").unwrap();
        let bush = assets
            .registry
            .default_state("minecraft:sweet_berry_bush")
            .unwrap();
        scene.set(20, 4, 20, web).unwrap();
        scene.set(24, 4, 20, bush).unwrap();
        let land = |scene: &mut World, x: f64, flying: bool| {
            let at = Vec3::new(x, 4.0, 20.5);
            let mut player = PlayerMotion::new(resources, at);
            player.fall_distance = 10.0;
            player.flying = flying;
            let from = at.add_vector(Vec3::new(0.0, 1.5, 0.0));
            let delta = at.subtract(from);
            player
                .history
                .add(sunrise_world::entity_move::MovementRecord {
                    from,
                    to: at,
                    original: Some(delta),
                });
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            // The order of the server's tick: the early pass, then the landing.
            w.server_stuck_in_blocks(from).unwrap();
            let pos = BlockPos::new(x.floor() as i32, 3, 20);
            let state = w.block(pos);
            w.check_fall_damage(delta.y, true, state, pos).unwrap();
            // The moves are still there for server_block_damage.
            assert_eq!(w.player.history.records().len(), 1);
            player
        };
        assert_eq!(land(&mut scene, 20.5, false).health.health(), 20.0);
        assert_eq!(land(&mut scene, 24.5, false).health.health(), 20.0);
        assert_eq!(land(&mut scene, 22.5, false).health.health(), 12.0);
        assert_eq!(land(&mut scene, 20.5, true).health.health(), 12.0);
    }

    /// A server's player sinking in powder snow: `PowderSnowBlock.entityInside`
    /// calls `makeStuckInBlock` while the block at its feet is powder snow,
    /// which forgets the fall in the same early pass, so the fall that carried
    /// it into the column is not counted (`fall_one_cm`) and the stone under
    /// the column does not hurt. The same sink with no snow in it is hurt.
    #[test]
    #[ignore = "daily"]
    fn a_server_player_sinking_in_powder_snow_takes_no_fall_damage() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        scene.set(20, 2, 20, stone).unwrap();
        scene.set(20, 3, 20, snow).unwrap();
        scene.set(20, 4, 20, snow).unwrap();
        scene.set(24, 2, 20, stone).unwrap();
        // The feet end on the stone, inside the column's bottom block.
        let sink = |scene: &mut World, x: f64| {
            let at = Vec3::new(x, 3.0, 20.5);
            let mut player = PlayerMotion::new(resources, at);
            player.fall_distance = 10.0;
            let from = Vec3::new(x, 4.5, 20.5);
            let delta = at.subtract(from);
            player
                .history
                .add(sunrise_world::entity_move::MovementRecord {
                    from,
                    to: at,
                    original: Some(delta),
                });
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.server_stuck_in_blocks(from).unwrap();
            let remembered = w.player.fall_distance;
            let pos = BlockPos::new(x.floor() as i32, 2, 20);
            let state = w.block(pos);
            w.check_fall_damage(delta.y, true, state, pos).unwrap();
            (player, remembered)
        };
        let (sunk, remembered) = sink(&mut scene, 20.5);
        assert_eq!(remembered, 0.0, "the column forgets the fall");
        assert_eq!(sunk.health.health(), 20.0, "no fall damage on the stone");
        assert!(
            !sunk.events.iter().any(|e| matches!(
                e,
                MotionEvent::Fall(
                    crate::landing::FallEvent::Statistic(_)
                        | crate::landing::FallEvent::Damage { .. }
                )
            )),
            "no fall distance is counted and no fall damage is dealt"
        );
        assert_eq!(sink(&mut scene, 24.5).0.health.health(), 12.0, "bare stone");
    }

    #[test]
    #[ignore = "daily"]
    fn standing_in_a_wither_rose_asks_for_its_effect() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let rose = assets
            .registry
            .default_state("minecraft:wither_rose")
            .unwrap();
        scene.set(20, 4, 20, rose).unwrap();
        let roses = |player: &PlayerMotion| {
            player
                .events
                .iter()
                .filter(|e| matches!(e, MotionEvent::InsideWitherRose))
                .count()
        };
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .controlled_simulation_tick(Default::default())
        .unwrap();
        assert_eq!(roses(&player), 1);
        // A server's player: its client moved it, the server applies the effect.
        player.events.clear();
        let from = player.position;
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .server_block_damage(from)
        .unwrap();
        assert_eq!(roses(&player), 1);
        // Two blocks away, nothing.
        let mut away = PlayerMotion::new(resources, Vec3::new(22.5, 4.0, 20.5));
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut away,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .controlled_simulation_tick(Default::default())
        .unwrap();
        assert_eq!(roses(&away), 0);
    }

    /// #8156: a window's own player carried by a boat does not travel, but it still freezes
    /// in powder snow and thaws out of it (`LivingEntity.aiStep`), or the frostbite overlay,
    /// which reads `ticks_frozen`, never shows.
    #[test]
    #[ignore = "daily"]
    fn a_passenger_in_powder_snow_freezes_and_thaws() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        scene.set(20, 4, 20, snow).unwrap();
        let in_snow = Vec3::new(20.5, 4.0, 20.5);
        let clear = Vec3::new(30.5, 4.0, 30.5);
        let mut player = PlayerMotion::new(resources, in_snow);
        player.client_side = true;
        let tick = |player: &mut PlayerMotion, scene: &mut World| {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player,
                scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .passenger_block_effects_tick()
            .unwrap();
        };
        // One tick of frost for each tick in powder snow, up to the 140 that freeze fully.
        for expected in 1..=5 {
            tick(&mut player, &mut scene);
            assert!(player.in_powder_snow);
            assert_eq!(player.ticks_frozen, expected);
        }
        for _ in 0..200 {
            tick(&mut player, &mut scene);
        }
        assert_eq!(player.ticks_frozen, PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
        assert!(player.is_fully_frozen());
        // Carried out of it: two ticks of frost thaw each tick.
        player.position = clear;
        player.old_position = clear;
        player.ticks_frozen = 5;
        for expected in [3, 1, 0, 0] {
            tick(&mut player, &mut scene);
            assert!(!player.in_powder_snow);
            assert_eq!(player.ticks_frozen, expected);
        }
        // What cannot freeze (a freeze-immune player) takes no frost in it.
        player.position = in_snow;
        player.old_position = in_snow;
        player.freeze_immune = true;
        tick(&mut player, &mut scene);
        assert_eq!(player.ticks_frozen, 0);
        // Block effects off (a mod's switch): nothing is sampled, the frost thaws.
        player.freeze_immune = false;
        player.block_effects = false;
        player.ticks_frozen = 10;
        tick(&mut player, &mut scene);
        assert!(!player.in_powder_snow);
        assert_eq!(player.ticks_frozen, 8);
    }

    #[test]
    #[ignore = "daily"]
    fn walking_through_powder_snow_asks_for_a_snowflake() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        scene.set(20, 4, 20, snow).unwrap();
        let at = Vec3::new(20.5, 4.0, 20.5);
        let from = at.subtract(Vec3::new(0.2, 0.0, 0.0));
        let snowflakes = |player: &PlayerMotion| {
            player
                .events
                .iter()
                .filter(|e| matches!(e, MotionEvent::Snowflake { .. }))
                .count()
        };
        let mut player = PlayerMotion::new(resources, at);
        let mut found = 0;
        for seed in 0..64 {
            player.random.set_seed(seed);
            player.events.clear();
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .server_block_damage(from)
            .unwrap();
            found = snowflakes(&player);
            if found > 0 {
                break;
            }
        }
        assert!(
            found > 0,
            "a server's player walking through powder snow must send a snowflake"
        );
        if let MotionEvent::Snowflake { position, velocity } = &player
            .events
            .iter()
            .find(|e| matches!(e, MotionEvent::Snowflake { .. }))
            .unwrap()
        {
            assert_eq!(position.y, 5.0);
            assert_eq!(velocity.y, f64::from(0.05_f32));
        }
        player.events.clear();
        player.random.set_seed(1);
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .server_block_damage(at)
        .unwrap();
        assert_eq!(snowflakes(&player), 0);
        player.client_side = true;
        player.events.clear();
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .controlled_simulation_tick(Default::default())
        .unwrap();
        assert_eq!(snowflakes(&player), 0);
    }

    #[test]
    #[ignore = "daily"]
    fn server_travel_moves_only_the_velocity() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let at = Vec3::new(20.5, 4.0, 20.5);
        let mut player = PlayerMotion::new(resources, at);
        let mut travel = |player: &mut PlayerMotion| {
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .server_travel()
            .unwrap()
        };
        // A knockback on the ground (vanilla's server sends 0.21840 0.27516
        // after a zombie's hit): ground friction, then gravity and drag.
        player.ground.on_ground = true;
        player.velocity = Vec3::new(-0.4, 0.3608, 0.0);
        travel(&mut player);
        assert!(
            (player.velocity.x + 0.2184).abs() < 1e-6,
            "{:?}",
            player.velocity
        );
        assert!(
            (player.velocity.y - 0.275184).abs() < 1e-6,
            "{:?}",
            player.velocity
        );
        assert_eq!(player.position, at);
        assert!(player.ground.on_ground);
        // Falling onto the ground hurts no one on the server's copy, and leaves
        // the fall to the client's moves.
        let health = player.health.health();
        player.position = Vec3::new(20.5, 4.5, 20.5);
        player.ground.on_ground = false;
        player.fall_distance = 10.0;
        player.velocity = Vec3::new(0.0, -1.0, 0.0);
        travel(&mut player);
        assert_eq!(player.velocity.y, -0.0784000015258789);
        assert_eq!(player.health.health(), health);
        assert_eq!(player.fall_distance, 10.0);
        assert!(player.events.is_empty());
    }

    /// `LivingEntity.handleFallFlyingCollisions`: a glide that meets a wall loses
    /// the horizontal speed it had, and the server's copy hurts by that loss,
    /// `(moveHorLength - newMoveHorLength) * 10 - 3`, as `minecraft:fly_into_wall`.
    /// The speed it starts the tick with is the client's own movement
    /// (`handleMovePlayer` gives the server copy its delta movement), so the
    /// loss is the speed the glide actually flew at.
    #[test]
    #[ignore = "daily"]
    fn a_glide_into_a_wall_hurts_by_the_speed_it_lost() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        // A wall in the way of a glide along +x, at feet height.
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        for y in 4..=5 {
            for z in 19..=21 {
                scene.set(23, y, z, stone).unwrap();
            }
        }
        let mut player = PlayerMotion::new(resources, Vec3::new(22.0, 4.0, 20.5));
        player.fall_flying = true;
        // Looking along +x (the `getLookAngle` of a flat -90 yaw) keeps the
        // glide on its course through `updateFallFlyingMovement`'s pull.
        player.yaw = -90.0;
        player.pitch = 0.0;
        player.carry_client_movement(Vec3::new(1.2, 0.0, 0.0));
        MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        }
        .server_travel()
        .unwrap();
        assert!(
            player
                .hurt_log
                .last()
                .is_some_and(|hurt| hurt.source == "minecraft:fly_into_wall"),
            "{:?}",
            player.hurt_log
        );
        assert!(player.health.health() < 20.0, "{}", player.health.health());
    }

    /// A client's own glide into a wall plays its fall sound but never hurts
    /// it (`handleFallFlyingCollisions`' playSound runs on both sides, the
    /// hurt is the server's alone), so the glider hears it.
    #[test]
    #[ignore = "daily"]
    fn a_clients_own_glide_into_a_wall_plays_the_fall_sound_and_does_not_hurt_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        // A wall in the way of a glide along +x, at feet height.
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        for y in 4..=5 {
            for z in 19..=21 {
                scene.set(23, y, z, stone).unwrap();
            }
        }
        let mut player = PlayerMotion::new(resources, Vec3::new(22.0, 4.0, 20.5));
        player.client_side = true;
        player.fall_flying = true;
        // Looking along +x keeps the glide on its course into the wall.
        player.yaw = -90.0;
        player.pitch = 0.0;
        player.carry_client_movement(Vec3::new(1.2, 0.0, 0.0));
        let loop_context = crate::test_resources::loop_context(
            sunrise_world::native_load_context::LoopSide::Client,
        );
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: &loop_context,
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.travel_fall_flying(&mut MoveGate::new()).unwrap();
        let is_fall = |e: &_| {
            matches!(
                e,
                MotionEvent::Fall(crate::landing::FallEvent::Sound { .. })
            )
        };
        assert_eq!(w.player.events.iter().filter(|e| is_fall(e)).count(), 1);
        // The sound must play only once on impact, not repeat on subsequent ticks (#12304):
        w.travel_fall_flying(&mut MoveGate::new()).unwrap();
        assert_eq!(w.player.events.iter().filter(|e| is_fall(e)).count(), 1);
        assert!(
            !w.player
                .hurt_log
                .last()
                .is_some_and(|hurt| hurt.source == "minecraft:fly_into_wall"),
            "a client's own glide does not hurt it: {:?}",
            w.player.hurt_log
        );
        assert_eq!(w.player.health.health(), 20.0);
    }

    /// `Entity.move(PISTON, …)` for the local player: a sideways push leaves it
    /// off the ground until its own move lands it again (the flags
    /// `sendChanges` sends after the block entities ticked), and one tick's
    /// pushes along an axis stop at 0.51 (`limitPistonMovement`).
    #[test]
    #[ignore = "daily"]
    fn a_piston_push_leaves_the_local_player_off_the_ground_within_its_budget() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        // On the scene's floor, clear of its stepped pyramid (|x|, |z| <= 10 from y = 4).
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let start = Vec3::new(20.5, 4.0, 20.5);
        let mut player = PlayerMotion::new(resources, start);
        player.client_side = true;
        player.ground.on_ground = true;
        let mut world = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        for _ in 0..2 {
            world
                .move_with_cause(MoverType::Piston, Vec3::new(0.0, 0.0, 0.3))
                .unwrap();
        }
        assert!(!player.ground.on_ground);
        assert!(!player.collision.horizontal);
        assert!(
            (player.position.z - (start.z + 0.51)).abs() < 1e-9,
            "{}",
            player.position.z
        );
    }

    #[test]
    #[ignore = "daily"]
    fn spectator_scroll_speed_controls_horizontal_and_vertical_flight() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let run = |steps| {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let start = Vec3::new(20.5, 12.0, 20.5);
            let mut player = PlayerMotion::new(resources, start);
            player.spectator = true;
            player.local_spectator = true;
            player.may_fly = true;
            player.flying_speed =
                sunrise_game_data::move_input::spectator_flying_speed(player.flying_speed, steps);
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(crate::sprint::Keys {
                forward: true,
                jump: true,
                ..Default::default()
            })
            .unwrap();
            player.position.subtract(start)
        };
        let stopped = run(-100);
        assert_eq!(stopped, Vec3::ZERO);
        let normal = run(0);
        let fast = run(10);
        assert!(normal.y > 0.0 && normal.z > 0.0);
        assert!((fast.y - normal.y * 2.0).abs() < 1e-6);
        assert!((fast.z - normal.z * 2.0).abs() < 1e-6);
    }

    #[test]
    #[ignore = "daily"]
    fn resident_spectator_flight_ignores_solid_and_climbable_blocks() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let run = |name: &str, spectator: bool| {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let state = assets.registry.default_state(name).unwrap();
            for x in 19..=23 {
                for y in 10..=17 {
                    for z in 19..=23 {
                        scene.set(x, y, z, state).unwrap();
                    }
                }
            }
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 12.0, 20.5));
            player.spectator = spectator;
            player.local_spectator = spectator;
            player.may_fly = spectator;
            player.flying = spectator;
            player.velocity = Vec3::new(0.4, 0.1, 0.4);
            let keys = crate::sprint::Keys {
                forward: true,
                jump: true,
                ..Default::default()
            };
            let mut trajectory = Vec::new();
            for _ in 0..4 {
                MotionWorld {
                    side: crate::motion::dry_side(),
                    tag_items: Some(&crate::motion::TEST_ITEMS),
                    block_registries: None,
                    loop_context: crate::test_resources::server_loop_context(),
                    damage_hooks: &crate::health::DamageHooks::NONE,
                    damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                    entities: &[],
                    player: &mut player,
                    scene: &mut scene,
                    game_time: 0,
                    health_rules: crate::world::HealthRules::default(),
                    assets,
                    collision_binding: binding,
                    resources,
                    health: &resources.health,
                }
                .controlled_simulation_tick(keys)
                .unwrap();
                trajectory.push((player.position, player.velocity));
            }
            trajectory
        };
        let air = run("minecraft:air", true);
        for name in [
            "minecraft:stone",
            "minecraft:ladder",
            "minecraft:vine",
            "minecraft:scaffolding",
        ] {
            assert_eq!(run(name, true), air, "spectator flight in {name}");
        }
        let air = run("minecraft:air", false);
        let ladder = run("minecraft:ladder", false);
        assert!(air.last().unwrap().1.y < 0.0);
        assert!(ladder.last().unwrap().1.y > 0.0);
    }

    #[test]
    #[ignore = "daily"]
    fn creative_and_spectator_preserve_hunger_when_switching_from_survival() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped hunger regression: prepared resources unavailable");
            return;
        };
        let resources = &v.motion;
        // Both abilities are set by creative/spectator mode changes for the
        // resident player and for LAN/dedicated guests.
        for spectator in [false, true] {
            for food in [0, 1, 20] {
                let mut player = PlayerMotion::new(resources, Vec3::ZERO);
                player.health.food.food = food;
                player.health.food.saturation = 0.0;
                player.health.food.exhaustion = 0.0;
                player.health.food.timer = 79;
                player.invulnerable = true;
                player.spectator = spectator;
                player.local_spectator = spectator;
                for _ in 0..160 {
                    player.cause_food_exhaustion(0.2);
                    player
                        .food_tick(
                            crate::test_resources::server_loop_context(),
                            level,
                            &resources.health,
                            Default::default(),
                        )
                        .unwrap();
                }
                assert_eq!(player.health.food.food, food);
                assert_eq!(player.health.food.saturation, 0.0);
                assert_eq!(player.health.food.exhaustion, 0.0);
                assert_eq!(player.health.health(), 20.0);
                assert!(!player.health.dead_or_dying());
                assert!(player.events.is_empty());

                // Pending exhaustion from survival is still processed, but an
                // empty food bar cannot hurt the now-invulnerable player.
                player.health.food.exhaustion = 5.0;
                player.health.food.timer = 79;
                player
                    .food_tick(
                        crate::test_resources::server_loop_context(),
                        level,
                        &resources.health,
                        Default::default(),
                    )
                    .unwrap();
                assert_eq!(player.health.food.food, (food - 1).max(0));
                assert_eq!(player.health.food.exhaustion, 1.0);
                assert_eq!(player.health.health(), 20.0);
                assert!(player.events.is_empty());

                // Returning to survival resumes exhaustion and starvation.
                player.health.food.food = food;
                player.health.food.exhaustion = 0.0;
                player.invulnerable = false;
                player.spectator = false;
                player.local_spectator = false;
                player.cause_food_exhaustion(0.2);
                assert_eq!(player.health.food.exhaustion, 0.2);
                player.health.food.exhaustion = 5.0;
                player.health.food.timer = 79;
                player
                    .food_tick(
                        crate::test_resources::server_loop_context(),
                        level,
                        &resources.health,
                        Default::default(),
                    )
                    .unwrap();
                assert_eq!(player.health.food.food, (food - 1).max(0));
                assert_eq!(player.health.health(), if food <= 1 { 19.0 } else { 20.0 });
                assert_eq!(
                    player.events.iter().any(|event| matches!(
                        event,
                        MotionEvent::Health(crate::health::HealthEvent::StarvationDamage(1.0))
                    )),
                    food <= 1
                );
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn player_fire_damage_queues_hurt_sound_only_for_fresh_hits() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped damage regression: prepared resources unavailable");
            return;
        };
        let mut test_level =
            crate::health::TestLevel::new(0).with_items(crate::items::Items::empty());
        let level = &mut test_level.level();
        let resources = &v.motion;
        for name in ["on_fire", "in_fire", "lava"] {
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
            let source = resources
                .health
                .damage
                .id(&format!("minecraft:{name}"))
                .unwrap();
            assert!(
                player
                    .hurt(level, &resources.health, Default::default(), source, 1.0)
                    .unwrap()
            );
            assert_eq!(
                player
                    .events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        MotionEvent::HurtSound("minecraft:entity.player.hurt_on_fire")
                    ))
                    .count(),
                1
            );
            assert_eq!(player.health.hurt_animation_time, 10);
            player.health.advance_clock();
            player.events.clear();
            assert!(
                !player
                    .hurt(level, &resources.health, Default::default(), source, 1.0)
                    .unwrap()
            );
            assert!(
                !player
                    .events
                    .iter()
                    .any(|e| matches!(e, MotionEvent::HurtSound(_)))
            );
            assert_eq!(
                player.health.hurt_animation_time, 9,
                "cooldown hit must not restart animation"
            );
            for _ in 0..20 {
                player.health.advance_clock();
            }
            assert_eq!(player.health.hurt_animation_time, 0);
            player.invulnerable = true;
            player.events.clear();
            assert!(
                !player
                    .hurt(level, &resources.health, Default::default(), source, 1.0)
                    .unwrap()
            );
            assert!(
                !player
                    .events
                    .iter()
                    .any(|e| matches!(e, MotionEvent::HurtSound(_)))
            );
        }
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let source = resources.health.damage.id("minecraft:mob_attack").unwrap();
        assert!(
            player
                .hurt_blocking(
                    level,
                    &resources.health,
                    Default::default(),
                    source,
                    2.0,
                    None
                )
                .unwrap()
                .hurt
        );
        assert_eq!(
            player
                .events
                .iter()
                .filter(|e| matches!(e, MotionEvent::HurtSound("minecraft:entity.player.hurt")))
                .count(),
            1
        );
        // A fatal hit plays the death sound rather than a hurt sound (#4570).
        let mut dying = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        assert!(
            dying
                .hurt(level, &resources.health, Default::default(), source, 100.0)
                .unwrap()
        );
        assert!(dying.health.dead_or_dying());
        assert!(
            !dying
                .events
                .iter()
                .any(|e| matches!(e, MotionEvent::HurtSound(_)))
        );
        // A shield that takes the whole arrow: onBlocked's sound, no damage
        // event, so the player hears no hurt sound.
        use sunrise_world::blocking_rules::{BlockingRules, DamageReduction, ItemDamageFunction};
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let source = resources.health.damage.id("minecraft:arrow").unwrap();
        let shield = crate::health::Blocking {
            rules: BlockingRules {
                delay_seconds: 0.25,
                disable_scale: 1.0,
                reductions: vec![DamageReduction {
                    horizontal_angle: 90.0,
                    types: None,
                    base: 0.0,
                    factor: 1.0,
                }],
                item_damage: ItemDamageFunction {
                    threshold: 3.0,
                    base: 1.0,
                    factor: 1.0,
                },
            },
            bypassed: false,
            pierce: false,
            angle: 0.0,
        };
        let outcome = player
            .hurt_blocking(
                level,
                &resources.health,
                Default::default(),
                source,
                4.0,
                Some(shield.clone()),
            )
            .unwrap();
        assert!(!outcome.hurt && outcome.sound && outcome.blocked == 4.0);
        assert_eq!(
            player.health.hurt.hurt_time, 10,
            "preserve server damage bookkeeping"
        );
        assert_eq!(
            player.health.hurt_animation_time, 0,
            "a fully blocked arrow must not animate hurt"
        );
        assert!(
            !player
                .events
                .iter()
                .any(|e| matches!(e, MotionEvent::HurtSound(_)))
        );
        // An unblocked hit after the shield block must still animate normally.
        for _ in 0..20 {
            player.health.advance_clock();
        }
        assert!(
            player
                .hurt(level, &resources.health, Default::default(), source, 4.0)
                .unwrap()
        );
        assert_eq!(player.health.hurt_animation_time, 10);
        player.health.advance_clock();
        assert!(
            !player
                .hurt_blocking(
                    level,
                    &resources.health,
                    Default::default(),
                    source,
                    4.0,
                    Some(shield)
                )
                .unwrap()
                .hurt
        );
        assert_eq!(
            player.health.hurt_animation_time, 9,
            "blocking must not erase or restart an existing animation"
        );
        let mut starving = PlayerMotion::new(resources, Vec3::ZERO);
        starving.health.food.food = 0;
        starving.health.food.timer = 79;
        starving
            .food_tick(
                crate::test_resources::server_loop_context(),
                level,
                &resources.health,
                Default::default(),
            )
            .unwrap();
        assert_eq!(starving.health.health(), 19.0);
        assert_eq!(
            starving.health.hurt_animation_time, 10,
            "starvation must still animate hurt"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_glide_tick_matches_vanilla_to_the_bit() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        // LivingEntity.updateFallFlyingMovement run on the 26.3 JVM from
        // (0.4, -0.3, 1.1): a climb (Mth.sin in the pull-up) and a dive.
        let cases = [
            (
                -25.3,
                37.7,
                [
                    0x3fd2_0750_bb9c_308e,
                    0xbfce_177a_a476_8fa8,
                    0x3ff1_3a5d_8654_8dc8,
                ],
            ),
            (
                12.9,
                -118.62,
                [
                    0x3fde_db16_996e_3d53,
                    0xbfd2_5548_1a43_d31f,
                    0x3fed_2aff_c5b0_6151,
                ],
            ),
        ];
        for (pitch, yaw, want) in cases {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 40.0, 20.5));
            player.glider = true;
            player.fall_flying = true;
            player.pitch = pitch;
            player.yaw = yaw;
            player.velocity = Vec3::new(0.4, -0.3, 1.1);
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.travel_fall_flying(&mut MoveGate::new()).unwrap();
            let v = w.player.velocity;
            assert_eq!(
                [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()],
                want,
                "{pitch} {yaw}: {v:?}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_glide_that_is_not_diving_keeps_the_fall_distance_at_one() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        // Entity.checkFallDistanceAccumulation: capped above -0.5 a tick, not below.
        for (dy, capped) in [(-0.3, true), (-0.49, true), (-0.8, false)] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 20.0, 20.5));
            player.glider = true;
            player.fall_flying = true;
            player.velocity = Vec3::new(0.0, dy, 0.6);
            player.fall_distance = 30.0;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.player_movement_tick([0.0, 0.0], false).unwrap();
            assert!(w.player.fall_flying);
            if capped {
                assert!(
                    w.player.fall_distance < 2.0,
                    "{dy}: {}",
                    w.player.fall_distance
                );
            } else {
                assert!(
                    w.player.fall_distance > 30.0,
                    "{dy}: {}",
                    w.player.fall_distance
                );
            }
        }
    }
    /// Footsteps on the prepared vanilla resources, when they are present:
    /// none while standing (gravity still moves the player every tick), one
    /// per `nextStep` metre while walking.
    #[test]
    #[ignore = "daily"]
    fn resident_water_landing_cancels_a_preset_fall() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for wet in [false, true] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            if wet {
                let water = assets.registry.default_state("minecraft:water").unwrap();
                for x in 19..=21 {
                    for z in 19..=21 {
                        scene.set(x, 3, z, water).unwrap();
                    }
                }
            }
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 20.0, 20.5));
            player.fall_distance = 30.0;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.move_self(&mut MoveGate::new(), Vec3::new(0.0, -30.0, 0.0))
                .unwrap();
            assert!(w.player.ground.on_ground);
            assert_eq!(w.player.fluids.was_touching_water, wet);
            if wet {
                assert_eq!(w.player.health.health(), 20.0);
                assert_eq!(w.player.fall_distance, 0.0);
            } else {
                assert!(w.player.health.health() < 20.0);
            }
        }
    }
    /// `Player.doWaterSplashEffect`: a spectator entering water makes no splash
    /// sound, particles or game event; everyone else does.
    #[test]
    #[ignore = "daily"]
    fn a_spectator_entering_water_makes_no_splash() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for spectator in [false, true] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 20.0, 20.5));
            player.spectator = spectator;
            player.local_spectator = spectator;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            sunrise_world::entity_fluid_tick::EntityFluidTickWorld::water_splash(&mut w).unwrap();
            assert_eq!(w.player.events.is_empty(), spectator);
        }
    }
    /// A client's own fall (multiplayer, a LAN guest, single player on its
    /// server thread) plays its landing but never hurts it: only the server
    /// does (`Entity.hurt` on a client), so a server that cancels fall damage
    /// leaves the screen still.
    #[test]
    #[ignore = "daily"]
    fn a_clients_own_fall_does_not_hurt_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for client_side in [false, true] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 20.0, 20.5));
            player.client_side = client_side;
            player.fall_distance = 30.0;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.move_self(&mut MoveGate::new(), Vec3::new(0.0, -30.0, 0.0))
                .unwrap();
            assert!(w.player.ground.on_ground);
            assert_eq!(w.player.fall_distance, 0.0);
            // LivingEntity.causeFallDamage's sounds play on both sides.
            assert!(w.player.events.iter().any(|e| matches!(
                e,
                MotionEvent::Fall(crate::landing::FallEvent::Sound {
                    sound: crate::landing::SceneSound::BigFall,
                    ..
                })
            )));
            let hurt = w.player.health.health() < 20.0;
            assert_eq!(hurt, !client_side);
            assert_eq!(w.player.health.hurt_animation_time > 0, !client_side);
            // The server's health then starts the client's hurt animation.
            if client_side {
                w.player.health.flash_health_change(20.0);
                assert_eq!(w.player.health.hurt_animation_time, 0);
                assert_eq!(w.player.health.hurt.cooldown, 0);
                w.player.health.flash_health_change(12.0);
                assert_eq!(w.player.health.hurt_animation_time, 10);
                // LocalPlayer.hurtTo's damageCooldownTime: the HUD's hearts blink.
                assert_eq!(w.player.health.hurt.cooldown, 20);
                w.player.health.flash_health_change(25.0);
                assert_eq!(w.player.health.hurt.cooldown, 10);
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn slow_falling_clears_the_fall_distance_so_landing_does_not_hurt() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for slow_falling in [false, true] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 9.0, 20.5));
            player.fall_distance = 30.0;
            player.status.slow_falling = slow_falling;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            for _ in 0..200 {
                if w.player.ground.on_ground {
                    break;
                }
                w.player_movement_tick([0.0, 0.0], false).unwrap();
            }
            assert!(w.player.ground.on_ground);
            if slow_falling {
                assert_eq!(w.player.health.health(), 20.0);
                assert_eq!(w.player.fall_distance, 0.0);
            } else {
                assert!(w.player.health.health() < 20.0);
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn a_server_copy_of_a_riptide_spin_counts_down_and_stands_again() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
        player.auto_spin_attack_ticks = 2;
        player.auto_spin_attack_dmg = 8.0;
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.update_player_pose().unwrap();
        assert_eq!(w.player.pose, crate::pose::Pose::SpinAttack);
        w.player.count_down_server_spin();
        w.update_player_pose().unwrap();
        assert_eq!(w.player.pose, crate::pose::Pose::SpinAttack);
        assert_eq!(w.player.auto_spin_attack_dmg, 8.0);
        w.player.count_down_server_spin();
        assert_eq!(w.player.auto_spin_attack_ticks, 0);
        assert_eq!(w.player.auto_spin_attack_dmg, 0.0);
        w.update_player_pose().unwrap();
        assert_eq!(w.player.pose, crate::pose::Pose::Standing);
        assert_eq!(w.player.dimensions.eye_height, 1.62);
        // Nothing to count once the spin is over.
        w.player.count_down_server_spin();
        assert_eq!(w.player.auto_spin_attack_ticks, 0);
    }
    /// #3684: `/attribute @s minecraft:scale base set 0.1` on the server's
    /// copy of a player. `LivingEntity.tick`'s `refreshDirtyAttributes` runs
    /// `onAttributeUpdated(SCALE)`, which calls `refreshDimensions`: the next
    /// tick the server checks the player's moves with a 0.06 × 0.18 box, not
    /// the 0.6 × 1.8 one that sent a small player back from every wall.
    #[test]
    #[ignore = "daily"]
    fn a_server_copy_takes_its_new_scale_box_the_next_tick() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.server_player_pose_tick().unwrap();
        assert_eq!(w.player.dimensions.width, 0.6);
        assert_eq!(w.player.dimensions.height, 1.8);
        // AttributeCommand's base set, as the server runs it.
        let key = w.player.attributes.key("minecraft:scale").unwrap();
        let handle = w
            .player
            .attributes
            .get_instance(Some(key))
            .unwrap()
            .unwrap();
        w.player
            .attributes
            .edit(&handle, |value, observer| {
                value.set_base_value(0.1, observer)
            })
            .unwrap();
        w.server_player_pose_tick().unwrap();
        assert_eq!(w.player.pose, crate::pose::Pose::Standing);
        assert_eq!(w.player.dimensions.width, 0.6 * 0.1);
        assert_eq!(w.player.dimensions.height, 1.8 * 0.1);
        assert_eq!(w.player.dimensions.eye_height, 1.62 * 0.1);
    }
    /// #3308: a swimmer who boards a boat stops swimming
    /// (`Entity.updateSwimming` needs `!isPassenger()`) and `updatePlayerPose`
    /// sits them up, eye at 1.62 instead of the swim's 0.4.
    #[test]
    #[ignore = "daily"]
    fn a_passenger_stops_swimming_and_stands() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
        player.sprinting = true;
        player.swimming = true;
        player.set_pose(crate::pose::Pose::Swimming).unwrap();
        assert_eq!(player.dimensions.eye_height, 0.4);
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.passenger_pose_tick().unwrap();
        assert!(!w.player.swimming);
        assert_eq!(w.player.pose, crate::pose::Pose::Standing);
        assert_eq!(w.player.dimensions.eye_height, 1.62);
    }
    /// A rider's own move (`rider_tick`): one beside a wall, holding forward, collides with it only
    /// when its look is turned to it, so its look packet's flag follows this tick's look.
    #[test]
    #[ignore = "daily"]
    fn a_riders_own_move_takes_this_ticks_look() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        for y in 4..=6 {
            scene.set(20, y, 21, stone).unwrap();
        }
        let mut collided = Vec::new();
        for yaw in [0.0, 180.0] {
            // A hair from the wall at +z: forward at yaw 0 runs into it.
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.69));
            player.yaw = yaw;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.rider_tick([0.0, 1.0]).unwrap();
            collided.push(w.player.collision.horizontal);
        }
        assert_eq!(collided, [true, false]);
    }
    /// A rider's fluids are this tick's before it moves: in water its own move is a fluid
    /// one (`travelInFluid`: 0.8 of the motion, minus gravity / 16, so y is -0.005), out of
    /// it an air one (gravity then 0.98: -0.0784), and the fall is forgotten either way.
    #[test]
    #[ignore = "daily"]
    fn a_riders_own_move_follows_the_fluid_it_is_in_now() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let water = assets.registry.default_state("minecraft:water").unwrap();
        for y in 6..=7 {
            scene.set(20, y, 20, water).unwrap();
        }
        let mut fell = Vec::new();
        for y in [6.2, 10.2] {
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, y, 20.5));
            player.fall_distance = 3.0;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.rider_tick([0.0, 0.0]).unwrap();
            assert_eq!(w.player.fall_distance, 0.0);
            assert!(!w.player.ground.on_ground);
            // Joined seated: the speed is the attribute's, not the 0 it started with.
            assert_eq!(w.player.speed, 0.1);
            fell.push(w.player.velocity.y);
        }
        assert!((fell[0] - -0.005).abs() < 1e-6, "{fell:?}");
        assert!((fell[1] - -0.0784).abs() < 1e-6, "{fell:?}");
    }
    /// #4509: a cushion seat clips the feet into the floor, so `can_fit_pose`
    /// rejects standing and would leave a swim pose; sit up anyway.
    #[test]
    #[ignore = "daily"]
    fn a_swimming_passenger_sits_up_even_when_standing_does_not_fit() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        // Feet inside the floor block, as on a cushion seat (y - 0.35): away
        // from the pyramid the scene's floor tops out at y = 4.
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 3.65, 20.5));
        player.swimming = true;
        player.set_pose(crate::pose::Pose::Swimming).unwrap();
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        assert!(!w.can_fit_pose(crate::pose::Pose::Standing).unwrap());
        w.passenger_pose_tick().unwrap();
        assert!(!w.player.swimming);
        assert_eq!(w.player.pose, crate::pose::Pose::Standing);
    }
    /// A mod's simulation of a player's tick (`native_simulate_player_move`) plays it on a
    /// copy: what the copy does (sprinting edits the speed attribute) stays in the copy.
    #[test]
    #[ignore = "daily"]
    fn a_copied_player_moves_on_its_own() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let resources = &v.motion;
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
        let walking = player.attribute("minecraft:movement_speed").unwrap();
        let mut copy = player.clone();
        copy.set_sprinting(true).unwrap();
        copy.velocity = Vec3::new(0.2, 0.0, 0.0);
        let sprinting = copy.attribute("minecraft:movement_speed").unwrap();
        assert!(
            (sprinting - walking * 1.3).abs() < 1e-6,
            "{walking} {sprinting}"
        );
        assert_eq!(
            player.attribute("minecraft:movement_speed").unwrap(),
            walking
        );
        assert!(!player.sprinting);
        assert_eq!(player.velocity, Vec3::ZERO);
        // The copy's attributes keep working after the original changes too.
        player.set_sprinting(true).unwrap();
        copy.set_sprinting(false).unwrap();
        assert_eq!(copy.attribute("minecraft:movement_speed").unwrap(), walking);
    }
    /// #4427: `!isPassenger()` where the swim flag is made, not only where the
    /// pose is chosen. The server's copy of a guest who boards a boat while
    /// swimming kept `SWIMMING` through `Entity.baseTick`, so it sat in the seat
    /// in the 0.6 box with its eye 0.4 above it, at the waterline, where the
    /// boat drowned and suffocated a player whose own screen showed them
    /// sitting up. Getting out starts the swim again, so it cannot stick off.
    #[test]
    #[ignore = "daily"]
    fn a_riding_guest_keeps_no_swim_in_the_fluid_phase() {
        // The boxes the flag picks, before the prepared resources below: the
        // swim's eye is the one at the waterline. Nothing here needs assets.
        assert_eq!(crate::pose::Pose::Swimming.dimensions(1.0).eye_height, 0.4);
        assert_eq!(crate::pose::Pose::Standing.dimensions(1.0).eye_height, 1.62);
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let water = assets.registry.default_state("minecraft:water").unwrap();
        for y in 4..=6 {
            scene.set(20, y, 20, water).unwrap();
        }
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        // `fluid_base_tick` samples `was_eye_in_water` before it updates the
        // fluids (`motion/fluids.rs:222`), so a fresh body needs one tick
        // before `is_under_water` can answer: the first call records the eye,
        // the second acts on it. Without that warm-up this test panicked as
        // soon as `.local/` existed, so it never ran for the author or CI.
        w.player.sprinting = true;
        w.fluid_base_tick().unwrap();
        w.fluid_base_tick().unwrap();
        assert!(w.player.is_under_water());
        assert!(w.player.swimming);
        // In the boat: `Entity.updateSwimming` keeps no swim for a passenger.
        // This is the assertion that fails on main, where the term is missing.
        w.player.is_passenger = true;
        w.fluid_base_tick().unwrap();
        assert!(!w.player.swimming);
        // Out of the boat the swim starts again.
        w.player.is_passenger = false;
        w.fluid_base_tick().unwrap();
        assert!(w.player.swimming);
    }
    #[test]
    #[ignore = "daily"]
    fn a_riptide_spin_lies_flat_and_ends_on_the_first_entity_it_touches() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let ahead = Aabb::new(Vec3::new(20.2, 9.0, 21.5), Vec3::new(20.8, 11.0, 22.1));
        for target in [None, Some(ahead)] {
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
            player.auto_spin_attack_ticks = 20;
            player.auto_spin_attack_dmg = 8.0;
            player.velocity = Vec3::new(0.0, 0.0, 1.0);
            player.spin_targets = target.map(|b| (7, b)).into_iter().collect();
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.simulation_tick([0.0, 0.0], false).unwrap();
            if target.is_some() {
                // Touched: the hit, no more spin, bounced back at a fifth.
                assert_eq!(w.player.spin_hit, Some(7));
                assert_eq!(w.player.auto_spin_attack_ticks, 0);
                assert!(w.player.velocity.z < 0.0, "{:?}", w.player.velocity);
                assert_eq!(w.player.pose, crate::pose::Pose::Standing);
            } else {
                assert_eq!(w.player.spin_hit, None);
                assert_eq!(w.player.auto_spin_attack_ticks, 19);
                assert_eq!(w.player.pose, crate::pose::Pose::SpinAttack);
                assert_eq!(w.player.dimensions.height, 0.6);
            }
        }
    }
    #[test]
    #[ignore = "daily"]
    fn a_landing_glide_lasts_a_tick_so_a_jump_keeps_its_speed() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.2, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.move_self(&mut MoveGate::new(), Vec3::new(0.0, -1.0, 0.0))
            .unwrap();
        assert!(w.player.ground.on_ground);
        w.player.set_sprinting(true).unwrap();
        w.player.glider = true;
        w.player.fall_flying = true;
        w.player.velocity = Vec3::new(0.0, 0.0, 1.5);
        // The landed glide's extra tick: the jump's sprint boost, no ground friction.
        w.player_movement_tick([0.0, 1.0], true).unwrap();
        assert!(w.player.fall_flying);
        assert!(w.player.velocity.y > 0.3, "jumped: {:?}", w.player.velocity);
        assert!(
            w.player.velocity.z > 1.5,
            "kept its speed: {:?}",
            w.player.velocity
        );
        // Then the predicted clear (an integrated server has no SetEntityData
        // round trip: the client plays it a tick later).
        w.player_movement_tick([0.0, 1.0], true).unwrap();
        assert!(!w.player.fall_flying);
    }

    /// #7616: on someone else's server the glide flag is `DATA_SHARED_FLAGS_ID`'s.
    /// `LivingEntity.updateFallFlying` clears it on the server only and
    /// `LocalPlayer` never ends a glide itself, so a client that predicts the
    /// clear clears it before the server's `SetEntityData` and the movement of
    /// the tick after the landing is air travel where vanilla still glides.
    #[test]
    #[ignore = "daily"]
    fn a_server_client_glides_until_the_servers_flag_clears() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.2, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.move_self(&mut MoveGate::new(), Vec3::new(0.0, -1.0, 0.0))
            .unwrap();
        assert!(w.player.ground.on_ground);
        w.player.set_sprinting(true).unwrap();
        w.player.glider = true;
        w.player.fall_flying = true;
        w.player.server_owns_glide = true;
        w.player.velocity = Vec3::new(0.0, 0.0, 1.5);
        // The landing tick's jump, gliding: vy = (0.42 - 0.08 * 0.25) * 0.98.
        w.player_movement_tick([0.0, 1.0], true).unwrap();
        assert!(w.player.fall_flying);
        assert!(
            (w.player.velocity.y - 0.392).abs() < 1e-6,
            "jump: {:?}",
            w.player.velocity
        );
        // The tick after it: the local `canGlide` failed on the landing tick,
        // but no `SetEntityData` has arrived, so the glide goes on — vanilla's
        // `LocalPlayer` glides here too. Its travel is the glide's
        // (0.392 - 0.02) * 0.98, not the air's (0.392 - 0.08) * 0.98.
        w.player_movement_tick([0.0, 1.0], true).unwrap();
        assert!(w.player.fall_flying, "only the server's flag ends a glide");
        assert!(
            (w.player.velocity.y - 0.36456).abs() < 1e-5,
            "glide travel: {:?}",
            w.player.velocity
        );
        // The server's cleared flag (0x80 gone), handled between ticks.
        w.player.fall_flying = false;
        w.player_movement_tick([0.0, 1.0], true).unwrap();
        assert!(!w.player.fall_flying);
        assert!(
            (w.player.velocity.y - 0.2788688).abs() < 1e-5,
            "air travel: {:?}",
            w.player.velocity
        );
    }

    #[test]
    #[ignore = "daily"]
    fn resident_water_and_lava_are_not_treated_as_air() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipping resident water/lava test: prepared resources unavailable");
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let water = assets.registry.default_state("minecraft:water").unwrap();
        for x in 19..=21 {
            for y in 3..=7 {
                for z in 19..=21 {
                    scene.set(x, y, z, water).unwrap();
                }
            }
        }
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert!(
            MovementStatisticsWorld::in_water(&mut w).unwrap(),
            "resident water must reach the player movement adapter"
        );
        assert!(MovementStatisticsWorld::eyes_in_water(&mut w).unwrap());
        assert!(
            !w.player.fluids.was_eye_in_water,
            "the first controlled tick must run only one fluid base phase"
        );
        assert!(
            (w.player.velocity.y + 0.005).abs() < 1e-5,
            "water drag/gravity must replace air travel: {:?}",
            w.player.velocity
        );
        let lava = assets.registry.default_state("minecraft:lava").unwrap();
        for x in 19..=21 {
            for y in 3..=7 {
                for z in 19..=21 {
                    w.scene.set(x, y, z, lava).unwrap();
                }
            }
        }
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert!(
            w.player.health.health() < 20.0,
            "lava must damage a survival player"
        );
        // Water extinguishes, swimming is a real pose, and deep water consumes air.
        for x in 19..=21 {
            for y in 3..=7 {
                for z in 19..=21 {
                    w.scene.set(x, y, z, water).unwrap();
                }
            }
        }
        w.player.fire_ticks = 160;
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert!(w.player.fire_ticks <= 0);
        w.player.air = -19;
        w.player.health.hurt.cooldown = 0;
        let hp = w.player.health.health();
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert_eq!(w.player.air, 0);
        assert!(w.player.health.health() < hp, "drowning must hurt");
        w.player.invulnerable = true;
        let hp = w.player.health.health();
        w.player.air = -19;
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert_eq!(w.player.health.health(), hp);
        w.player.invulnerable = false;
        w.player.air = 300;
        w.controlled_simulation_tick(crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        })
        .unwrap();
        assert!(w.player.sprinting);
        assert!(
            !w.player.swimming,
            "sprint input follows the swimming phase"
        );
        w.controlled_simulation_tick(crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        })
        .unwrap();
        assert!(w.player.swimming);
        assert_eq!(w.player.pose, crate::pose::Pose::Swimming);
        // Direct fire contact ignites; resistance prevents damage but does not hide flames.
        let fire = assets.registry.default_state("minecraft:fire").unwrap();
        for x in 19..=21 {
            for y in 3..=7 {
                for z in 19..=21 {
                    w.scene.set(x, y, z, fire).unwrap();
                }
            }
        }
        w.player.position = Vec3::new(20.5, 4.0, 20.5);
        w.player.velocity = Vec3::ZERO;
        w.player.fire_ticks = -20;
        w.player.health.hurt.cooldown = 0;
        w.player.ticks_frozen = 140;
        let hp = w.player.health.health();
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert!(
            w.player.fire_ticks < 0,
            "direct fire hurts during the immunity delay"
        );
        assert_eq!(
            w.player.ticks_frozen, 0,
            "fire contact clears freeze during the delay"
        );
        assert!(w.player.health.health() < hp);
        w.player.status.fire_resistance = true;
        w.player.health.hurt.cooldown = 0;
        let hp = w.player.health.health();
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert_eq!(w.player.health.health(), hp);
        w.player.invulnerable = true;
        w.player.fire_ticks = -20;
        w.player.ticks_frozen = 140;
        w.controlled_simulation_tick(Default::default()).unwrap();
        assert_eq!(w.player.ticks_frozen, 0);
        assert_eq!(
            w.player.fire_ticks, -19,
            "creative preserves the fire-contact delay"
        );
        for _ in 0..18 {
            w.apply_effects_from_blocks().unwrap();
        }
        assert_eq!(w.player.fire_ticks, -1);
        w.apply_effects_from_blocks().unwrap();
        assert_eq!(
            w.player.fire_ticks, 1,
            "creative clamps only after ignition"
        );
        w.player.ticks_frozen = 140;
        w.player.ignite_for_ticks(160).unwrap();
        assert_eq!(w.player.ticks_frozen, 0);
        assert_eq!(w.player.fire_ticks, 1);
        w.player.invulnerable = false;
        // Sprint swimming must keep full input, not the dry crawl/sneak multiplier.
        for x in 19..=21 {
            for y in 2..=7 {
                for z in 19..=30 {
                    w.scene.set(x, y, z, water).unwrap();
                }
            }
        }
        w.player.position = Vec3::new(20.5, 4.0, 20.5);
        w.player.velocity = Vec3::ZERO;
        w.player.local_crouching = false;
        w.player.swimming = true;
        w.player.sprinting = true;
        w.player.set_pose(crate::pose::Pose::Swimming).unwrap();
        for _ in 0..30 {
            w.controlled_simulation_tick(crate::sprint::Keys {
                forward: true,
                sprint: true,
                ..Default::default()
            })
            .unwrap();
        }
        assert!(
            w.player.velocity.z > 0.165,
            "native sprint swim speed must not receive crawl slowdown: {:?}",
            w.player.velocity
        );
        assert!(!w.player.moving_slowly());
        w.player.position = Vec3::new(20.5, 4.0, 20.5);
        w.player.velocity = Vec3::ZERO;
        w.player.pitch = 45.0;
        w.controlled_simulation_tick(crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        })
        .unwrap();
        assert!(
            w.player.velocity.y < -0.04,
            "look down must steer a swimming player downward"
        );
        w.player.position = Vec3::new(20.5, 4.0, 20.5);
        w.player.velocity = Vec3::ZERO;
        w.player.pitch = -45.0;
        w.controlled_simulation_tick(crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        })
        .unwrap();
        assert!(
            w.player.velocity.y > 0.02,
            "look up must steer a submerged swimmer upward"
        );
        let extra = sunrise_core::nbt::Tag::compound([
            ("Fire", sunrise_core::nbt::Tag::Short(160)),
            ("Air", sunrise_core::nbt::Tag::Short(8)),
        ]);
        let mut level = crate::save::Level {
            health: 13.0,
            food: 11,
            saturation: 2.25,
            player_extra: Some(extra),
            flying: true,
            ..Default::default()
        };
        let mut pending = true;
        w.player
            .load_saved_state_once(&mut pending, &level)
            .unwrap();
        assert_eq!((w.player.fire_ticks, w.player.air), (160, 8));
        assert!(w.player.flying);
        assert_eq!(
            (
                w.player.health.health(),
                w.player.health.food.food,
                w.player.health.food.saturation
            ),
            (13.0, 11, 2.25)
        );
        let mut respawn = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        respawn.load_saved_state_once(&mut pending, &level).unwrap();
        assert_eq!((respawn.fire_ticks, respawn.air), (0, 300));
        assert!(!respawn.flying);
        assert_eq!(
            (respawn.health.health(), respawn.health.food.food),
            (20.0, 20)
        );
        // Pending restore with missing `Fire` sets the owner's fire counter to zero.
        let missing_fire = crate::save::Level {
            player_extra: Some(sunrise_core::nbt::Tag::compound([(
                "Air",
                sunrise_core::nbt::Tag::Short(12),
            )])),
            ..Default::default()
        };
        let mut restored_missing = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        restored_missing.fire_ticks = 99;
        let mut pending_missing = true;
        restored_missing
            .load_saved_state_once(&mut pending_missing, &missing_fire)
            .unwrap();
        assert_eq!((restored_missing.fire_ticks, restored_missing.air), (0, 12));
        assert!(!pending_missing);
        // Reopening another world restores its state, including a saved death.
        pending = true;
        level.health = 0.0;
        w.player
            .load_saved_state_once(&mut pending, &level)
            .unwrap();
        assert!(w.player.health.dead_or_dying());
        assert!(!pending);
        w.player.fluids.was_touching_water = false;
        assert!(
            w.player.moving_slowly(),
            "dry crawling must still slow input"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn resident_swimming_uses_previous_eyes_and_requires_water_at_the_feet() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let water = assets.registry.default_state("minecraft:water").unwrap();
        for y in 4..=6 {
            scene.set(20, y, 20, water).unwrap();
        }
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.player.local_crouching = true;
        let sprint = crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        };
        w.fluid_base_tick().unwrap();
        assert!(w.player.is_eye_in_fluid(WATER));
        assert!(!w.player.is_under_water());
        w.player.sprint_input_tick(sprint).unwrap();
        assert!(
            !w.player.sprinting,
            "new eye immersion cannot bypass crouching"
        );
        w.fluid_base_tick().unwrap();
        assert!(w.player.is_under_water());
        w.player.sprint_input_tick(sprint).unwrap();
        assert!(w.player.sprinting);
        assert!(!w.player.swimming, "sprint starts after the base tick");
        w.fluid_base_tick().unwrap();
        assert!(w.player.swimming);
        let air = assets.registry.default_state("minecraft:air").unwrap();
        w.scene.set(20, 4, 20, air).unwrap();
        w.player.swimming = false;
        w.fluid_base_tick().unwrap();
        assert!(w.player.is_under_water());
        assert!(
            !w.player.swimming,
            "starting a swim requires water in the feet cell"
        );
        w.player.swimming = true;
        w.fluid_base_tick().unwrap();
        assert!(
            w.player.swimming,
            "an existing swim only requires touching water"
        );
        w.player.flying = true;
        w.fluid_base_tick().unwrap();
        assert!(!w.player.swimming);
        w.player.flying = false;
        w.player.spectator = true;
        w.player.local_spectator = true;
        w.scene.set(20, 4, 20, water).unwrap();
        w.fluid_base_tick().unwrap();
        assert!(
            w.player.swimming,
            "spectator flight is applied later in aiStep"
        );

        w.player.swimming = false;
        w.player.is_passenger = true;
        w.begin_fluid_tick().unwrap();
        let passenger = w.swim_entry().expect("ask before excluding a passenger");
        w.finish_fluid_tick(Some((passenger, true))).unwrap();
        assert!(!w.player.swimming);

        w.player.is_passenger = false;
        w.begin_fluid_tick().unwrap();
        let at = w.swim_entry().unwrap();
        w.player.position.x += 1.0;
        w.finish_fluid_tick(Some((at, true))).unwrap();
        assert!(
            !w.player.swimming,
            "a stale entry is not applied or queried again"
        );

        w.player.flying = true;
        assert!(w.swim_entry().is_none());
        w.player.flying = false;
        w.player.swimming = true;
        assert!(w.swim_entry().is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn resident_fire_precedes_first_tick_lava_and_water_extinguishing() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for name in ["minecraft:lava", "minecraft:water"] {
            let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
            let fluid = assets.registry.default_state(name).unwrap();
            scene.set(20, 4, 20, fluid).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
            player.fire_ticks = 160;
            player.fall_distance = 8.0;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.fluid_base_tick().unwrap();
            assert_eq!(
                w.player.health.health(),
                19.0,
                "base on-fire damage: {name}"
            );
            if name == "minecraft:lava" {
                assert_eq!(w.player.fire_ticks, 159);
                assert_eq!(w.player.fall_distance, 8.0, "first tick excludes lava");
                w.fluid_base_tick().unwrap();
                assert_eq!(
                    w.player.fall_distance, 4.0,
                    "later ticks halve exactly once"
                );
            } else {
                assert_eq!(w.player.fire_ticks, 0, "water extinguishes after the hurt");
                assert_eq!(w.player.fall_distance, 0.0);
                w.player.fire_ticks = -7;
                w.fluid_base_tick().unwrap();
                assert_eq!(
                    w.player.fire_ticks, -7,
                    "clearing fire retains negative delay"
                );
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_air_stays_synced_while_server_air_drops() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let water = assets.registry.default_state("minecraft:water").unwrap();
        scene.set(20, 4, 20, water).unwrap();
        scene.set(20, 5, 20, water).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.player.air = 123;
        w.player.client_side = true;
        w.player.respiration = 3;
        let mut untouched_random = w.player.random.clone();
        for _ in 0..10 {
            w.fluid_base_tick().unwrap();
            w.tick_environment_damage().unwrap();
        }
        assert_eq!(w.player.air, 123);
        assert_eq!(
            w.player.random.next_double(),
            untouched_random.next_double()
        );
        w.player.client_side = false;
        w.player.respiration = 0;
        for _ in 0..10 {
            w.tick_environment_damage().unwrap();
        }
        assert_eq!(w.player.air, 113);
    }

    #[test]
    #[ignore = "daily"]
    fn resident_bubble_columns_and_nautilus_preserve_their_air_rules() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let water = assets.registry.default_state("minecraft:water").unwrap();
        scene.set(20, 4, 20, water).unwrap();
        scene.set(20, 5, 20, water).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        for (extra_effect, expected_air) in [
            (None, -19),
            (Some("water_breathing"), -15),
            (Some("conduit_power"), -15),
        ] {
            let mut effects = crate::effects::PlayerEffects::default();
            effects.add(crate::effects::EffectInstance::new(
                "breath_of_the_nautilus",
                200,
                0,
            ));
            if let Some(id) = extra_effect {
                effects.add(crate::effects::EffectInstance::new(id, 200, 0));
            }
            w.player.status = effects.status();
            assert!(w.player.status.breath_of_the_nautilus);
            w.player.air = -19;
            w.fluid_base_tick().unwrap();
            w.tick_environment_damage().unwrap();
            assert_eq!(w.player.air, expected_air);
            assert_eq!(w.player.health.health(), 20.0);
        }
        w.player.status.water_breathing = false;
        for (name, nautilus) in [
            ("minecraft:bubble_column", false),
            ("minecraft:bubble_column", true),
            ("minecraft:air", true),
        ] {
            w.scene
                .set(20, 5, 20, assets.registry.default_state(name).unwrap())
                .unwrap();
            w.player.status.breath_of_the_nautilus = nautilus;
            w.player.air = -19;
            w.fluid_base_tick().unwrap();
            w.tick_environment_damage().unwrap();
            assert_eq!(w.player.air, -15, "{name}, nautilus={nautilus}");
            assert_eq!(w.player.health.health(), 20.0);
        }
        w.scene.set(20, 5, 20, water).unwrap();
        w.player.status.breath_of_the_nautilus = false;
        w.player.air = -19;
        w.fluid_base_tick().unwrap();
        w.tick_environment_damage().unwrap();
        assert_eq!(w.player.air, 0);
        assert_eq!(w.player.health.health(), 18.0);
    }

    #[test]
    #[ignore = "daily"]
    fn resident_mixed_fluids_use_lava_height_for_ground_jumps() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for (water_level, lava_level, ground_jump) in [(0, 6, true), (6, 0, false)] {
            let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
            for (name, level, x) in [
                ("minecraft:water", water_level, 20),
                ("minecraft:lava", lava_level, 21),
            ] {
                let mut state = assets
                    .registry
                    .state(assets.registry.default_state(name).unwrap())
                    .unwrap()
                    .clone();
                state.properties.insert("level".into(), level.to_string());
                scene
                    .set(x, 4, 20, assets.registry.id(&state).unwrap())
                    .unwrap();
            }
            let mut player = PlayerMotion::new(resources, Vec3::new(21.0, 4.0, 20.5));
            player.ground.on_ground = true;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.fluid_base_tick().unwrap();
            assert!(w.player.fluids.was_touching_water && w.player.is_in_lava());
            assert_eq!(w.player.fluid_height(LAVA) <= 0.4, ground_jump);
            assert_eq!(w.player.fluid_height(WATER) > 0.4, ground_jump);
            w.dry_tick(TickInput::PreparedLocal {
                direction: [0.0; 2],
                jumping: true,
            })
            .unwrap();
            assert_eq!(w.player.no_jump_delay == 10, ground_jump);
        }
    }

    /// The player's fluid heights, which `EntityRef::visit_fluid_heights` reads: lava sources at x 20 and
    /// water sources at x 21, y 4..=5 (each surface at 5 + 8/9). Standing at y 4 the player is
    /// that surface less 4 deep in each fluid it touches, from its own bottom, as a mob is
    /// (`mobs::living::fluid_heights`): lava, water, both where they meet (a tie), or neither.
    #[test]
    #[ignore = "daily"]
    fn resident_fluid_heights_are_measured_from_the_feet() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("Prepared resources unavailable; the player fluid heights did not run");
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        for (name, x) in [("minecraft:lava", 20), ("minecraft:water", 21)] {
            let source = assets.registry.default_state(name).unwrap();
            for y in 4..=5 {
                scene.set(x, y, 20, source).unwrap();
            }
        }
        // A source's height is the `f32` 8/9 (`8 / 9F`), so the depth is 1 + that, in `f64`.
        let depth = 1.0 + f64::from(8.0_f32 / 9.0);
        // (x, water height, lava height)
        for (x, water, lava) in [
            (20.5, 0.0, depth),
            (21.5, depth, 0.0),
            (21.0, depth, depth),
            (25.5, 0.0, 0.0),
        ] {
            let mut player = PlayerMotion::new(resources, Vec3::new(x, 4.0, 20.5));
            player.ground.on_ground = true;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.fluid_base_tick().unwrap();
            let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
            let got_water = w.player.fluid_height(WATER);
            let got_lava = w.player.fluid_height(LAVA);
            assert!(near(got_water, water), "water at x {x}: {got_water}");
            assert!(near(got_lava, lava), "lava at x {x}: {got_lava}");
            assert_eq!(w.player.fluids.was_touching_water, water > 0.0, "x {x}");
            assert_eq!(w.player.is_in_lava(), lava > 0.0, "x {x}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn footsteps_follow_the_walked_distance_not_the_tick() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let assets = &v.assets;
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let (binding, resources) = (&v.collision, &v.motion);
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut steps = |player: &mut PlayerMotion, keys: crate::sprint::Keys, ticks: usize| {
            let mut count = 0;
            for _ in 0..ticks {
                MotionWorld {
                    side: crate::motion::dry_side(),
                    tag_items: Some(&crate::motion::TEST_ITEMS),
                    block_registries: None,
                    loop_context: crate::test_resources::server_loop_context(),
                    damage_hooks: &crate::health::DamageHooks::NONE,
                    damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                    entities: &[],
                    player: &mut *player,
                    scene: &mut scene,
                    game_time: 0,
                    health_rules: crate::world::HealthRules::default(),
                    assets,
                    collision_binding: binding,
                    resources,
                    health: &resources.health,
                }
                .controlled_simulation_tick(keys)
                .unwrap();
                count += std::mem::take(&mut player.events)
                    .iter()
                    .filter(|e| matches!(e, MotionEvent::Emission { .. }))
                    .count();
            }
            count
        };
        // Settle onto the floor, then stand still.
        steps(&mut player, Default::default(), 20);
        assert!(player.ground.on_ground);
        assert_eq!(steps(&mut player, Default::default(), 100), 0);
        let start = player.position;
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        let walked = steps(&mut player, forward, 100);
        let metres = player.position.subtract(start).length() * 0.6;
        assert!(metres > 5.0, "walked {metres}");
        assert!(
            (walked as f64 - metres).abs() <= 1.5,
            "{walked} steps over {metres} step-metres"
        );
    }
    /// Vanilla sprint is a state, not a held key: `LocalPlayer.aiStep` starts
    /// it with the sprint key and stops it only on a vanilla stop condition.
    /// Releasing the key while swimming keeps the sprint and its swim speed.
    #[test]
    #[ignore = "daily"]
    fn a_sprint_survives_the_sprint_key_coming_up_while_swimming() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let water = assets.registry.default_state("minecraft:water").unwrap();
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        let sprinting = crate::sprint::Keys {
            sprint: true,
            ..forward
        };
        // The same swim with the sprint key held, and with the key released
        // once the sprint has started: the speed must not change.
        let mut swims = Vec::new();
        for release in [false, true] {
            let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
            for x in 19..=21 {
                for y in 4..=8 {
                    for z in 19..=31 {
                        scene.set(x, y, z, water).unwrap();
                    }
                }
            }
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            let mut speed = Vec::new();
            for tick in 0..12 {
                // The key comes up on the fourth tick, after the sprint has
                // started and the player swims.
                let keys = if release && tick >= 4 {
                    forward
                } else {
                    sprinting
                };
                w.controlled_simulation_tick(keys).unwrap();
                speed.push(w.player.velocity.z);
            }
            assert!(
                w.player.sprinting,
                "the sprint state survives the sprint key in water"
            );
            assert!(w.player.swimming, "a sprinting player in water swims");
            swims.push(speed);
        }
        assert_eq!(
            swims[0], swims[1],
            "the swim speed must not drop when the sprint key comes up"
        );
    }

    /// Vanilla: `LivingEntity.jumpFromGround` adds its 0.2 forward impulse
    /// while the sprint state holds, so a jump taken after the sprint key
    /// comes up is still a sprint jump.
    #[test]
    #[ignore = "daily"]
    fn a_sprint_jump_keeps_its_impulse_when_the_sprint_key_comes_up() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        let sprinting = crate::sprint::Keys {
            sprint: true,
            ..forward
        };
        for _ in 0..20 {
            w.controlled_simulation_tick(sprinting).unwrap();
        }
        assert!(w.player.ground.on_ground, "the player settles on the floor");
        assert!(w.player.sprinting, "the sprint key starts the sprint");
        let running = w.player.velocity.z;
        // The sprint key comes up and the player jumps.
        w.controlled_simulation_tick(crate::sprint::Keys {
            jump: true,
            ..forward
        })
        .unwrap();
        assert!(
            w.player.sprinting,
            "the sprint state survives the sprint key in the air"
        );
        assert!(
            w.player.velocity.z > running + 0.05,
            "the sprint jump keeps its forward impulse: {:?} vs {running}",
            w.player.velocity
        );
    }

    /// Vanilla `LocalPlayer.aiStep`: an item in use whose `use_effects` do not
    /// allow sprinting (a raised shield) keeps the sprint key, and a
    /// double-tap of forward, from starting a sprint; an item that allows it
    /// (a spear) does not.
    #[test]
    #[ignore = "daily"]
    fn an_item_in_use_stops_a_sprint_from_starting_unless_it_allows_sprinting() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        let sprint_key = crate::sprint::Keys {
            sprint: true,
            ..forward
        };
        w.player.item_use_speed = Some(0.2);
        w.player.item_use_slows_sprint = true;
        for _ in 0..10 {
            w.controlled_simulation_tick(sprint_key).unwrap();
        }
        assert!(!w.player.sprinting, "a raised shield stops the sprint key");
        // Forward, off, forward again: the double-tap would sprint.
        for keys in [forward, Default::default(), forward, forward] {
            w.controlled_simulation_tick(keys).unwrap();
        }
        assert!(!w.player.sprinting, "a raised shield stops a double-tap");
        // A spear's use_effects allow sprinting.
        w.player.item_use_speed = Some(1.0);
        w.player.item_use_slows_sprint = false;
        w.controlled_simulation_tick(sprint_key).unwrap();
        assert!(w.player.sprinting, "an item that can_sprint lets it start");
    }

    /// Vanilla `LocalPlayer.isSprintingPossible`: blindness
    /// (`Player.isMobilityRestricted`) keeps the sprint key from starting a
    /// sprint and stops a running one (`shouldStopRunSprinting`).
    #[test]
    #[ignore = "daily"]
    fn blindness_stops_a_sprint_and_keeps_one_from_starting() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        let sprint_key = crate::sprint::Keys {
            forward: true,
            sprint: true,
            ..Default::default()
        };
        w.controlled_simulation_tick(sprint_key).unwrap();
        assert!(w.player.sprinting);
        w.player.mobility_restricted = true;
        w.controlled_simulation_tick(sprint_key).unwrap();
        assert!(!w.player.sprinting, "blindness stops a running sprint");
        for _ in 0..10 {
            w.controlled_simulation_tick(sprint_key).unwrap();
        }
        assert!(
            !w.player.sprinting,
            "blindness keeps the sprint key from starting one"
        );
        w.player.mobility_restricted = false;
        w.controlled_simulation_tick(sprint_key).unwrap();
        assert!(w.player.sprinting);
    }

    #[test]
    #[ignore = "daily"]
    fn server_forced_flight_survives_without_permission_to_toggle_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("skipped forced flight: prepared resources unavailable");
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let start = Vec3::new(20.5, 20.0, 20.5);
        let mut player = PlayerMotion::new(resources, start);
        player.may_fly = false;
        player.flying = true;
        player.flying_speed = 0.0;
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        // Idle, movement in all directions, and repeated jump presses must
        // neither cancel server-forced flight nor move a zero-speed flyer.
        for tick in 0..60 {
            w.controlled_simulation_tick(crate::sprint::Keys {
                forward: tick % 4 == 0,
                backward: tick % 4 == 1,
                left: tick % 4 == 2,
                right: tick % 4 == 3,
                jump: tick % 2 == 0,
                shift: tick % 3 == 0,
                ..Default::default()
            })
            .unwrap();
            assert!(w.player.flying, "server-forced flight ended on tick {tick}");
            assert_eq!(w.player.position, start);
            assert_eq!(w.player.velocity, Vec3::ZERO);
        }
        // A later abilities update from the server can still end flight.
        w.player.flying = false;
        for _ in 0..3 {
            w.controlled_simulation_tick(crate::sprint::Keys::default())
                .unwrap();
        }
        assert!(!w.player.flying);
        assert!(w.player.position.y < start.y);
    }

    /// Vanilla `Player.getFlyingSpeed`: a flying player moves at the ability
    /// speed, doubled while the sprint state holds. The sprint key starts the
    /// state; releasing it does not change the speed.
    #[test]
    #[ignore = "daily"]
    fn the_flight_speed_follows_the_sprint_state_not_the_sprint_key() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 3).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 10.0, 20.5));
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        w.player.may_fly = true;
        w.player.flying = true;
        let forward = crate::sprint::Keys {
            forward: true,
            ..Default::default()
        };
        let sprinting = crate::sprint::Keys {
            sprint: true,
            ..forward
        };
        assert_eq!(
            w.flying_speed().unwrap(),
            0.05,
            "a flying player without a sprint moves at the ability speed"
        );
        // The sprint key starts the sprint, and the state doubles the speed.
        w.controlled_simulation_tick(sprinting).unwrap();
        assert!(w.player.sprinting, "the sprint key starts the sprint");
        assert_eq!(
            w.flying_speed().unwrap(),
            0.1,
            "a sprinting player flies at twice the ability speed"
        );
        // Releasing the sprint key keeps the state, so the speed stays.
        w.controlled_simulation_tick(forward).unwrap();
        assert!(
            w.player.sprinting,
            "the sprint state survives the sprint key in the air"
        );
        assert_eq!(
            w.flying_speed().unwrap(),
            0.1,
            "the flight speed follows the sprint state, not the sprint key"
        );
    }
    /// #9858: `LivingEntity.tick` counts `fallFlyTicks` after `aiStep`, so
    /// `updateFallFlying` sees last tick's count plus one: the glider wears
    /// on the 20th glide tick, not the 19th.
    #[test]
    #[ignore = "daily"]
    fn a_glider_wears_on_the_twentieth_glide_tick() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 100.0, 20.5));
        player.glider = true;
        player.fall_flying = true;
        let mut w = MotionWorld {
            side: crate::motion::dry_side(),
            tag_items: Some(&crate::motion::TEST_ITEMS),
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            game_time: 0,
            health_rules: crate::world::HealthRules::default(),
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
        };
        for tick in 1..=19 {
            w.player_movement_tick([0.0, 0.0], false).unwrap();
            assert!(w.player.fall_flying, "still gliding on tick {tick}");
            assert_eq!(w.player.glider_wear, 0, "no wear by tick {tick}");
        }
        w.player_movement_tick([0.0, 0.0], false).unwrap();
        assert_eq!(
            w.player.glider_wear, 1,
            "the 20th glide tick wears the glider"
        );
        assert_eq!(w.player.fall_fly_ticks, 20);
    }
    /// `LivingEntity.travelInAir` falls at 0.1 a tick on a client whose chunk below isn't loaded,
    /// but 26.3's `ClientLevel.hasChunk` is always `true`: a client's player over a chunk that
    /// hasn't come falls under gravity, as a server's does.
    #[test]
    #[ignore = "daily"]
    fn a_player_over_an_unloaded_chunk_falls_under_gravity() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        for client_side in [true, false] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            // Far outside the test scene's chunks.
            let at = Vec3::new(10_000.5, 20.0, 10_000.5);
            assert!(!scene.chunks.contains_key(&(10_000 >> 4, 10_000 >> 4)));
            let mut player = PlayerMotion::new(resources, at);
            player.client_side = client_side;
            MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            }
            .controlled_simulation_tick(Default::default())
            .unwrap();
            assert_eq!(
                player.velocity.y, -0.0784000015258789,
                "client_side={client_side}"
            );
        }
    }
    /// `LivingEntity.aiStep`'s "freezing" part runs on a `ServerLevel` only: a client's player
    /// keeps the frost modifier and the frozen ticks the server sent, takes no freeze damage, and
    /// does not make the modifier again once the server's attributes remove it.
    #[test]
    #[ignore = "daily"]
    fn a_clients_player_takes_its_frost_from_the_server() {
        use sunrise_protocol::packets::play::{AttributeModifier, AttributeSnapshot};
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 1).unwrap();
        let mut player = PlayerMotion::new(resources, Vec3::new(20.5, 4.0, 20.5));
        player.client_side = true;
        let speed = player
            .attributes
            .key("minecraft:movement_speed")
            .unwrap()
            .attribute()
            .registry_id();
        // The server's frost at 100% frozen: movement_speed takes -0.05 (a float) from 0.1 (a float).
        let from_server = |modifiers: Vec<AttributeModifier>| AttributeSnapshot {
            attribute: speed,
            base: f64::from(0.1f32),
            modifiers,
        };
        crate::lan::attributes::apply(
            &mut player.attributes,
            &[from_server(vec![AttributeModifier {
                id: "minecraft:powder_snow".into(),
                amount: f64::from(-0.05f32),
                operation: 0,
            }])],
        );
        player.ticks_frozen = 140;
        let frozen_speed = f64::from(0.1f32) + f64::from(-0.05f32);
        let mut run = |player: &mut PlayerMotion, ticks: usize| {
            for _ in 0..ticks {
                MotionWorld {
                    side: crate::motion::dry_side(),
                    tag_items: Some(&crate::motion::TEST_ITEMS),
                    block_registries: None,
                    loop_context: crate::test_resources::server_loop_context(),
                    damage_hooks: &crate::health::DamageHooks::NONE,
                    damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                    entities: &[],
                    player,
                    scene: &mut scene,
                    game_time: 0,
                    health_rules: crate::world::HealthRules::default(),
                    assets,
                    collision_binding: binding,
                    resources,
                    health: &resources.health,
                }
                .controlled_simulation_tick(Default::default())
                .unwrap();
            }
        };
        // Forty ticks reach a multiple of the freeze damage's forty.
        run(&mut player, 40);
        assert_eq!(
            player.attribute("minecraft:movement_speed").unwrap(),
            frozen_speed
        );
        assert_eq!(player.ticks_frozen, 140);
        assert_eq!(player.health.health(), 20.0);
        assert!(!player.events.iter().any(|e| matches!(
            e,
            MotionEvent::Health(crate::health::HealthEvent::FreezeDamage(_))
        )));
        // The server's next attributes carry no frost: the client's ticks do not bring it back.
        crate::lan::attributes::apply(&mut player.attributes, &[from_server(Vec::new())]);
        run(&mut player, 40);
        assert_eq!(
            player.attribute("minecraft:movement_speed").unwrap(),
            f64::from(0.1f32)
        );
        assert_eq!(player.ticks_frozen, 140);
    }
    /// `LocalPlayer.isSuppressingSlidingDownLadder` is `!abilities.flying && super...()`, where
    /// `LivingEntity`'s is `isShiftKeyDown()`: a flying player on the client keeps sliding down a
    /// ladder whether it sneaks or not. The server's player (`ServerPlayer` has no override) only
    /// looks at the sneak.
    #[test]
    #[ignore = "daily"]
    fn a_flying_client_does_not_stop_sliding_down_a_ladder_by_sneaking() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        // (client_side, flying, sneaking, suppressing)
        for (client_side, flying, sneaking, want) in [
            (true, false, true, true),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, false),
            (false, false, true, true),
            (false, true, true, true),
            (false, true, false, false),
        ] {
            let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(0.5, 64.0, 0.5));
            player.client_side = client_side;
            player.flying = flying;
            player.shift_key_down = sneaking;
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            assert_eq!(
                w.suppressing_ladder_slide().unwrap(),
                want,
                "client_side={client_side} flying={flying} sneaking={sneaking}"
            );
        }
    }

    /// `Player.getBlockSpeedFactor`: `!abilities.flying && !isFallFlying() ?
    /// super.getBlockSpeedFactor() : 1.0F` (#16176). A creative player flying
    /// at y -59.8 over soul sand (its top at -60.125) or gliding there moves as
    /// it does over grass; walking on the soul sand it keeps 0.4 of its speed.
    #[test]
    #[ignore = "daily"]
    fn a_flying_or_gliding_player_is_not_slowed_by_soul_sand() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, binding, resources) = (&v.assets, &v.collision, &v.motion);
        let mut scene = World::test_scene_with_placements(assets, &[], 2).unwrap();
        // How much of a 0.1 step east the move leaves in the velocity.
        let mut kept = |floor: &str, y: f64, flying: bool, gliding: bool| {
            let state = assets.registry.default_state(floor).unwrap();
            scene.set(20, -61, 20, state).unwrap();
            let mut player = PlayerMotion::new(resources, Vec3::new(20.5, y, 20.5));
            (player.may_fly, player.flying) = (flying, flying);
            (player.glider, player.fall_flying) = (gliding, gliding);
            player.velocity = Vec3::new(0.1, 0.0, 0.0);
            let mut w = MotionWorld {
                side: crate::motion::dry_side(),
                tag_items: Some(&crate::motion::TEST_ITEMS),
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
                damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                entities: &[],
                player: &mut player,
                scene: &mut scene,
                game_time: 0,
                health_rules: crate::world::HealthRules::default(),
                assets,
                collision_binding: binding,
                resources,
                health: &resources.health,
            };
            w.move_self(&mut MoveGate::new(), Vec3::new(0.1, 0.0, 0.0))
                .unwrap();
            w.player.velocity.x / 0.1
        };
        let (soul_sand, grass) = ("minecraft:soul_sand", "minecraft:grass_block");
        assert_eq!(kept(grass, -59.8, true, false), 1.0);
        assert_eq!(kept(soul_sand, -59.8, true, false), 1.0, "flying");
        assert_eq!(kept(soul_sand, -59.8, false, true), 1.0, "gliding");
        let walking = kept(soul_sand, -60.125, false, false);
        assert!((walking - 0.4).abs() < 1.0e-6, "walking: {walking}");
    }

    /// Both landing sources use the world's frozen definitions and current
    /// damage tags, including a tag-only reload with no pack definitions left.
    #[test]
    #[ignore = "daily"]
    fn datapack_damage_landing_uses_world_armor_tags_and_exhaustion() {
        use crate::{assets::Assets, motion::MotionResources, world::World};
        use sunrise_world::loot::PackOverlay;
        let root = crate::prepared_test_root::prepared_root(&[]);
        let assets = Assets::load(&root).unwrap();
        let collision = crate::collisions::load(&root, assets.registry).unwrap();
        let resources = MotionResources::load(&root, &assets).unwrap();
        let files = vec![
            (
                "damage_type/minecraft:fall".into(),
                vec![br#"{"message_id":"fall","scaling":"never","exhaustion":0.75}"#.to_vec()],
            ),
            (
                "damage_type/minecraft:stalagmite".into(),
                vec![br#"{"message_id":"stalagmite","scaling":"never","exhaustion":0.5}"#.to_vec()],
            ),
            (
                "tags/minecraft:damage_type/bypasses_armor".into(),
                vec![br#"{"replace":true,"values":[]}"#.to_vec()],
            ),
        ];
        let open = resources
            .health
            .with_packs(&root, &PackOverlay::new(&files), false)
            .unwrap();
        let reloaded = open.with_packs(&root, &PackOverlay::NONE, true).unwrap();
        let mut scene = World::test_scene_with_placements(&assets, &[], 1).unwrap();
        for (source, exhaustion, name) in [
            (LandingDamage::Fall, 0.75, "minecraft:fall"),
            (LandingDamage::Stalagmite, 0.5, "minecraft:stalagmite"),
        ] {
            for (health, bypass) in [(&resources.health, true), (&open, false), (&reloaded, true)] {
                let mut player = crate::motion::PlayerMotion::new(&resources, Vec3::ZERO);
                let key = player.attributes.key("minecraft:armor").unwrap();
                let armor = player.attributes.get_instance(Some(key)).unwrap().unwrap();
                player
                    .attributes
                    .edit(&armor, |a, o| a.set_base_value(20.0, o))
                    .unwrap();
                BlockLandingWorld::cause_fall_damage(
                    &mut MotionWorld {
                        side: crate::motion::dry_side(),
                        entities: &[],
                        player: &mut player,
                        scene: &mut scene,
                        game_time: 0,
                        health_rules: crate::world::HealthRules::default(),
                        assets: &assets,
                        collision_binding: &collision,
                        resources: &resources,
                        health,
                        tag_items: Some(&crate::motion::TEST_ITEMS),
                        block_registries: None,
                        loop_context: crate::test_resources::server_loop_context(),
                        damage_hooks: &crate::health::DamageHooks::NONE,
                        damage_tags: &crate::motion::TEST_DAMAGE_TAGS,
                    },
                    7.0,
                    1.0,
                    source,
                )
                .unwrap();
                if bypass {
                    assert_eq!(player.health.health(), 16.0, "{name}");
                } else {
                    assert!(
                        player.health.health() > 16.0 && player.health.health() < 20.0,
                        "{name}"
                    );
                }
                assert_eq!(player.hurt_log.last().unwrap().source, name);
                let expected = if std::ptr::eq(health, &resources.health) {
                    0.0
                } else {
                    exhaustion
                };
                assert_eq!(player.health.food.exhaustion, expected, "{name}");
            }
        }
    }
}
