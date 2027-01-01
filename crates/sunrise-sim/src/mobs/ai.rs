//! The per-tick mob update in vanilla order (`Entity.baseTick`, `LivingEntity.baseTick/tick/aiStep`, `Mob.serverAiStep`) and the dispatch to each species family's goals and special behaviour.
pub use freezing::{can_freeze, gaze_disguised, wears_gaze_disguise};
mod base_tick;
mod block_walk;
mod effects;
mod feeding;
mod flower_contact;
mod freezing;
mod social;
use crate::store::base::{BaseFlags, EntityBase, RemovalReason};
use crate::store::key::EntityKey;
pub use base_tick::tick_swing;
use base_tick::{BaseTick, base_tick, continue_base_tick, finish_air, freeze_tick};
#[cfg(test)]
pub(super) use block_walk::MobInsideAccess;
#[cfg(test)]
pub(crate) use block_walk::effects_from_blocks;
#[cfg(test)]
use block_walk::walk_and_freeze;
use block_walk::{
    InsideTemperature, MobBlockWalk, eye_bounds, flush_mob_inside_hostless, in_wall,
    start_block_walk,
};
#[cfg(any(test, feature = "test-support"))]
pub use effects::tick_effects;
#[cfg(test)]
use effects::tick_effects_hurting;
use effects::{EffectPass, tick_effects_until_hurt};
use flower_contact::flower_contact_effects;
use social::check_despawn;
pub use social::{
    accepts_damage, after_hurt, age_up, ambient_sound, ate, can_age_up, can_use_golden_dandelion,
    cat_sound, despawn_check, eating_sound, eating_sound_is_bound, eating_sound_with_variants,
    emits_movement, feed_animal, feed_animal_with_variants, forgive_dead_player,
    forgive_dead_player_with_change, forgives_dead_player, make_age_locked_particle,
    movement_sounds, requires_custom_persistence, set_age_locked_data, sound_volume, swim_sound,
    walk_target_value,
};
#[cfg(test)]
use social::{
    check_despawn_at, feline_removed_when_far, never_removed_when_far, turtle_ambient_silent,
};
pub(super) use social::{
    chicken_sound, cow_sound, farm_sound, inherited_voice_sounds, pig_sound, play_ambient,
    wolf_sound,
};
#[cfg(test)]
pub(super) use social::{play_cat_ambient, play_farm_ambient, play_wolf_ambient};
use std::ops::ControlFlow;

pub use super::combat::do_hurt_target;
pub use feeding::takes_food;

use super::{
    Damage, DamageKind, Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobTurn, MobWorld, OldLiving,
    Species, Who, aquatic,
    control::{BodyRotation, LookControl, MoveControl},
    farm,
    goals::{Cx, GoalSelector},
    hostile,
    nav::Navigation,
    path::{PATH_TYPES, Path},
    push::root_vehicle,
    undead,
};
use crate::blocks::Fluid;
use crate::breathing::{AirStep, Breath};
use crate::health::DamageLevel;
use sunrise_core::{
    geometry::{Aabb, Axis, ShapeOp, Vec3, VoxelShape},
    random::RandomSource,
};
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};
use sunrise_world::native_load_context::{LoopContext, LoopSide};

#[cfg(test)]
#[path = "effect_modifier_tests.rs"]
pub(crate) mod effect_modifier_tests;
#[cfg(test)]
#[path = "fall_flying_tests.rs"]
mod fall_flying_tests;
#[path = "ai_glide.rs"]
mod glide;
use glide::update_fall_flying;
#[cfg(test)]
#[path = "cramming_tests.rs"]
mod cramming_tests;
#[cfg(test)]
#[path = "wet_fire_tests.rs"]
mod wet_fire_tests;

mod step;
pub(super) use step::inherited_step_sound;

use crate::powder_snow::particle_velocity as powder_snow_particle_velocity;

#[derive(Clone, Debug, Default)]
pub struct Ai {
    /// `Mob.homePosition` and `homeRadius`: where a restricted mob stays (a lead's holder, a happy ghast's float area).
    pub home: Option<([i32; 3], i32)>,
    /// Mob keeps homePosition even when clearHome makes homeRadius -1. Active homes still use `home`; this only retains its hidden position.
    last_home_position: [i32; 3],
    pub goals: GoalSelector,
    pub targets: GoalSelector,
    pub nav: Navigation,
    pub(super) navigation_redirect: Option<Box<super::nav::Redirect>>,
    pub mov: MoveControl,
    pub look: LookControl,
    pub body: BodyRotation,
    /// JumpControl.jump (requested this tick).
    pub jump: bool,
    /// LivingEntity.jumping
    pub jumping: bool,
    pub no_jump_delay: i32,
    pub xxa: f32,
    pub yya: f32,
    pub zza: f32,
    pub speed: f32,
    pub target: Option<Who>,
    pub last_hurt_by: Option<Who>,
    pub last_hurt_by_time: i32,
    /// The bare UUID of an unresolved `lastHurtByMob` (see `hurt_by`).
    pub last_hurt_by_ref: Option<[i32; 4]>,
    /// Ticks left during which kills count as player kills.
    pub last_hurt_by_player: i32,
    pub no_action_time: i32,
    pub ai_paused: bool, // A mod paused serverAiStep (`MobRef::set_ai_paused`): mobs/ai_pause.rs.
    pub panicking: bool,
    pub malus: [Option<f32>; PATH_TYPES],
    /// A path computed in canUse and consumed by start.
    pub pending_path: Option<Path>,
    /// `OwnerHurtTargetGoal.timestamp`: the owner's `getLastHurtMobTimestamp` the goal last started on. On the mob, not the goal, so the mob tick can tell that a pet has nothing new to read without building the level's player views.
    pub owner_hurt_timestamp: i32,
    /// `OwnerHurtByTargetGoal.timestamp`: the owner's `getLastHurtByMobTimestamp` the goal last started on. On the mob, not the goal, so the mob tick can tell that a pet has nothing new to read without building the level's player views.
    pub owner_hurt_by_timestamp: i64,
    /// Sensing: line-of-sight results cached for one tick.
    pub seen_cache: Vec<(Who, bool)>,
    /// Swing animation progress (attackAnim) and ticks.
    pub swing_time: i32,
    pub swinging: bool,
    /// The current swing's `SwingDescription.durationTicks`; 0 is the default 6.
    pub swing_duration: i32,
    /// Walked distance and the next footstep.
    pub steps: super::living::Steps,
}
impl Ai {
    /// `Mob.getHomePosition`, including the position retained by clearHome.
    pub fn home_position(&self) -> [i32; 3] {
        self.home.map_or(self.last_home_position, |(pos, _)| pos)
    }
    /// Adopt only the two persistent home fields after loading Mob data.
    pub fn restore_home(&mut self, pos: [i32; 3], radius: i32) {
        self.last_home_position = pos;
        self.home = (radius != -1).then_some((pos, radius));
    }
    /// `Mob.clearHome`: clear the radius, retaining the position.
    pub fn clear_home(&mut self) {
        self.last_home_position = self.home_position();
        self.home = None;
    }
    /// `Mob.isWithinRestriction(pos)`: an unrestricted mob is within everywhere.
    pub fn is_within_home(&self, p: [i32; 3]) -> bool {
        self.home
            .is_none_or(|(c, r)| super::goals::within_home(c, r, p))
    }
}
impl Mob {
    /// `LivingEntity.getCurrentSwingDuration`: 6 ticks unless a swing set its own.
    pub fn swing_duration(&self) -> i32 {
        if self.ai.swing_duration > 0 {
            self.ai.swing_duration
        } else {
            6
        }
    }
    /// `SwingState.startIfAble`: a swing past the first half of the current one restarts it.
    fn start_swing(&mut self, duration: i32) -> bool {
        let half = self.swing_duration() / 2;
        if self.ai.swinging && self.ai.swing_time >= 0 && self.ai.swing_time < half {
            return false;
        }
        self.ai.swing_time = -1;
        self.ai.swinging = true;
        self.ai.swing_duration = duration.max(1);
        true
    }
    /// Whether the current swing is the off hand's (`swing_hand`'s arm inverted); a swing that named no hand is the main hand's.
    pub fn swing_is_off_hand(&self, synced: MobSyncedRef<'_>) -> bool {
        self.extra
            .swing_right_arm
            .is_some_and(|right| right == synced.main_arm_left())
    }
    /// `LivingEntity.isSwinging`: a swing is under way, whichever hand it names. The local player's model mirrors its swing through `swing_right_arm` only.
    pub fn is_swinging(&self) -> bool {
        self.ai.swinging || self.extra.swing_right_arm.is_some()
    }
    /// LivingEntity.swing
    pub fn swing(&mut self) {
        if self.start_swing(6) {
            self.extra.swing_right_arm = None;
            self.extra.swing_stab = false;
        }
    }
    /// `LivingEntity.swing(hand, animation, false)` for a swing of `duration` ticks (`getModifiedSwingDuration`): the arm is `hand.asArm(mainArm)`.
    pub fn swing_hand(&mut self, synced: MobSyncedRef<'_>, off_hand: bool, duration: i32) {
        if self.start_swing(duration) {
            self.extra.swing_right_arm = Some(!off_hand != synced.main_arm_left());
            self.extra.swing_stab = false;
        }
    }
    /// `swing_hand` for a swing of `animation`, lengthened or shortened by this mob's haste, conduit power or mining fatigue (`LivingEntity.getModifiedSwingDuration`). Whether the swing started (`SwingState.startIfAble`).
    pub fn swing_hand_modified(
        &mut self,
        synced: MobSyncedRef<'_>,
        off_hand: bool,
        animation: crate::first_person_sim::SwingAnimation,
    ) -> bool {
        let amplifier = |id: &str| {
            self.extra
                .effects
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.amplifier)
        };
        let dig_speed = amplifier("minecraft:haste").max(amplifier("minecraft:conduit_power"));
        let fatigue = amplifier("minecraft:mining_fatigue");
        let duration = crate::first_person_sim::swing_duration(animation, dig_speed, fatigue);
        if self.start_swing(duration) {
            self.extra.swing_right_arm = Some(!off_hand != synced.main_arm_left());
            self.extra.swing_stab = animation.kind == 2;
            return true;
        }
        false
    }
}
/// The module implementing a species' behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Farm,
    Undead,
    Hostile,
    Aquatic,
    Generic,
    /// No goals at all (Giant).
    Inert,
    Witch,
    Enderman,
    Tame,
    /// Blazes and ghasts.
    Nether,
    Golem,
    Illager,
    /// Piglins, brutes, hoglins and zoglins.
    Piglin,
    Equine,
    Phantom,
    /// Slimes and magma cubes.
    Cube,
    Guardian,
    Shulker,
    Vex,
    Ravager,
    Wither,
    Allay,
    Villager,
    Trader,
    Breeze,
    Sniffer,
    HappyGhast,
    Warden,
    Creaking,
    /// Nautili and zombie nautili.
    Nautilus,
    Strider,
    Bat,
    Bee,
    Panda,
    PolarBear,
}
pub fn family(s: Species) -> Family {
    use Species as S;
    match s {
        S::Pig | S::Cow | S::Mooshroom | S::Sheep | S::Chicken => Family::Farm,
        S::Zombie
        | S::Husk
        | S::Drowned
        | S::ZombieVillager
        | S::Skeleton
        | S::Stray
        | S::Bogged
        | S::Parched
        | S::WitherSkeleton
        | S::ZombifiedPiglin => Family::Undead,
        S::Creeper | S::Spider | S::CaveSpider | S::Silverfish | S::Endermite => Family::Hostile,
        S::Squid
        | S::GlowSquid
        | S::Cod
        | S::Tadpole
        | S::Salmon
        | S::TropicalFish
        | S::Pufferfish
        | S::Dolphin
        | S::Axolotl => Family::Aquatic,
        S::Giant => Family::Inert,
        S::Witch => Family::Witch,
        S::Wolf | S::Cat => Family::Tame,
        S::Blaze | S::Ghast => Family::Nether,
        S::IronGolem | S::SnowGolem | S::CopperGolem => Family::Golem,
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner => Family::Illager,
        S::Vex => Family::Vex,
        S::Ravager => Family::Ravager,
        S::Wither => Family::Wither,
        S::Allay => Family::Allay,
        S::Creaking => Family::Creaking,
        S::Villager => Family::Villager,
        S::WanderingTrader => Family::Trader,
        S::Breeze => Family::Breeze,
        S::Sniffer => Family::Sniffer,
        S::HappyGhast => Family::HappyGhast,
        S::Piglin | S::PiglinBrute | S::Hoglin | S::Zoglin => Family::Piglin,
        S::Horse
        | S::Donkey
        | S::Mule
        | S::SkeletonHorse
        | S::ZombieHorse
        | S::Camel
        | S::CamelHusk
        | S::Llama
        | S::TraderLlama => Family::Equine,
        S::Nautilus | S::ZombieNautilus => Family::Nautilus,
        S::Phantom => Family::Phantom,
        S::Enderman => Family::Enderman,
        S::Slime | S::MagmaCube | S::SulfurCube => Family::Cube,
        S::Guardian | S::ElderGuardian => Family::Guardian,
        S::Warden => Family::Warden,
        S::Shulker => Family::Shulker,
        S::Strider => Family::Strider,
        S::Bat => Family::Bat,
        S::Bee => Family::Bee,
        S::Panda => Family::Panda,
        S::PolarBear => Family::PolarBear,
        _ => Family::Generic,
    }
}
/// The `setPathfindingMalus` calls of the vanilla constructors, base classes first: the species' own register may still change them.
fn constructor_maluses(m: &mut Mob) {
    use super::path::PathType as P;
    use Species as S;
    let s = m.species();
    // `Animal()`: no walking through fire, and a wide berth around it.
    let animal = matches!(
        s,
        S::Armadillo
            | S::Axolotl
            | S::Bee
            | S::Camel
            | S::CamelHusk
            | S::Cat
            | S::Chicken
            | S::Cow
            | S::Donkey
            | S::Fox
            | S::Frog
            | S::Goat
            | S::HappyGhast
            | S::Hoglin
            | S::Horse
            | S::Llama
            | S::Mule
            | S::Mooshroom
            | S::Nautilus
            | S::Ocelot
            | S::Panda
            | S::Parrot
            | S::Pig
            | S::PolarBear
            | S::Rabbit
            | S::Sheep
            | S::SkeletonHorse
            | S::Sniffer
            | S::Strider
            | S::TraderLlama
            | S::Turtle
            | S::Wolf
            | S::ZombieHorse
            | S::ZombieNautilus
    );
    // `AbstractVillager()`, `AbstractPiglin()` and `CopperGolem()` say the same.
    if animal
        || matches!(
            s,
            S::Villager | S::WanderingTrader | S::Piglin | S::PiglinBrute | S::CopperGolem
        )
    {
        m.set_malus(P::FireInNeighbor, 16.0);
        m.set_malus(P::Fire, -1.0);
    }
    match s {
        S::Fox => {
            m.set_malus(P::DamagingInNeighbor, 0.0);
            m.set_malus(P::Damaging, 0.0);
        }
        S::Parrot => {
            m.set_malus(P::FireInNeighbor, -1.0);
            m.set_malus(P::Fire, -1.0);
            m.set_malus(P::Cocoa, -1.0);
        }
        S::Frog => {
            m.set_malus(P::Water, 4.0);
            m.set_malus(P::Trapdoor, -1.0);
        }
        S::Goat | S::Wolf => {
            m.set_malus(P::PowderSnow, -1.0);
            m.set_malus(P::OnTopOfPowderSnow, -1.0);
        }
        S::CopperGolem => m.set_malus(P::DamagingInNeighbor, 16.0),
        S::Blaze => {
            m.set_malus(P::Water, -1.0);
            m.set_malus(P::Lava, 8.0);
            m.set_malus(P::FireInNeighbor, 0.0);
            m.set_malus(P::Fire, 0.0);
        }
        S::ZombifiedPiglin | S::WitherSkeleton => m.set_malus(P::Lava, 8.0),
        _ => {}
    }
}
/// Brain-backed vanilla `getTarget` overrides. Piglins and hoglins use Sunrise's `ai.target` as the stand-in for their brain memory.
pub fn brain_target(mob: &Mob, _base: &EntityBase) -> Option<Option<Who>> {
    Some(match mob.species() {
        Species::Warden => super::warden::brain_target(mob),
        Species::Breeze | Species::Creaking => super::monster_brain::attack_target(mob),
        Species::Axolotl => mob
            .extra
            .animal_brain
            .as_ref()
            .and_then(|b| b.mem.attack_target.value()),
        Species::Frog => super::frog::attack_target(mob),
        Species::Piglin | Species::PiglinBrute | Species::Hoglin | Species::Zoglin => mob.ai.target,
        _ => return None,
    })
}

/// Whether `Brain.setMemory(ATTACK_TARGET, ...)` reaches what the mob's brain acts on (#934): every species [`brain_target`] reads but the frog, whose target belongs to its running tongue attack.
pub fn writes_brain_target(mob: &Mob, base: &EntityBase) -> bool {
    match mob.species() {
        Species::Frog => false,
        Species::Axolotl => mob.extra.animal_brain.is_some(),
        _ => brain_target(mob, base).is_some(),
    }
}

/// `Brain.setMemory(ATTACK_TARGET, target)` / `eraseMemory` (#934): the memory each brain keeps it in, non-expiring, with `ai.target` mirrored where the brain mirrors it. No species setter side effects. False when [`writes_brain_target`] is false.
pub fn set_brain_target(
    mob: &mut Mob,
    base: &EntityBase,
    target: Option<Who>,
    player_id: Option<u32>,
) -> bool {
    if !writes_brain_target(mob, base) {
        return false;
    }
    match mob.species() {
        Species::Warden => super::warden_brain::mem(mob).set_target(target, player_id),
        Species::Breeze | Species::Creaking => {
            super::monster_brain::set_attack_target(mob, base, target);
        }
        Species::Axolotl => {
            super::animal_brain::mem(mob).attack_target.set_opt(target);
            mob.ai.target = target;
        }
        // The piglin, piglin brute, hoglin and zoglin brains keep it in the mob's own target slot (what `brain_target` reads).
        _ => mob.ai.target = target,
    }
    true
}

pub fn register(m: &mut Mob) {
    constructor_maluses(m);
    // Raider subclasses call super.registerGoals() first.
    super::raider::register(m);
    match family(m.species()) {
        Family::Farm => farm::register(m),
        Family::Undead => undead::register(m),
        Family::Hostile => hostile::register(m),
        Family::Aquatic => aquatic::register(m),
        // Turtle.registerGoals has its own list, none of the generic goals.
        Family::Generic if m.species() == Species::Turtle => super::turtle::register(m),
        Family::Generic if m.species() == Species::Armadillo => super::armadillo::register(m),
        Family::Generic if m.species() == Species::Frog => super::frog::register(m),
        Family::Generic if m.species() == Species::Fox => super::fox::register(m),
        Family::Generic if m.species() == Species::Parrot => super::parrot::register(m),
        Family::Generic if m.species() == Species::Rabbit => super::rabbit::register(m),
        Family::Generic if m.species() == Species::Ocelot => super::tame::register_ocelot(m),
        Family::Generic => {
            generic(m);
            if m.species() == Species::Frog {
                // `Frog()`: SmoothSwimmingMoveControl(85, 10, 0.02, 0.1, true). The speed attribute is 1.0, so the controller's scaling is what keeps a frog at a walking pace on land.
                m.ai.mov.kind = super::control::MoveKind::SmoothSwimming {
                    max_turn_x: 85.0,
                    max_turn_y: 10.0,
                    in_water: 0.02,
                    outside: 0.1,
                    gravity: true,
                };
            }
            if m.species() == Species::Goat {
                super::goat::register(m);
            }
        }
        Family::Inert => {}
        Family::Witch => super::witch::register(m),
        Family::Tame if m.species() == Species::Cat => super::tame::register_cat(m),
        Family::Tame => super::tame::register(m),
        Family::Nether if m.species() == Species::Ghast => super::nether::register_ghast(m),
        Family::Nether => super::nether::register_blaze(m),
        Family::Golem if m.species() == Species::IronGolem => super::golem::register_iron(m),
        Family::Golem if m.species() == Species::CopperGolem => super::copper_golem::register(m),
        Family::Golem => super::golem::register_snow(m),
        Family::Illager if m.species() == Species::Pillager => super::illager::register_pillager(m),
        Family::Illager if m.species() == Species::Evoker => super::illager::register_evoker(m),
        Family::Illager if m.species() == Species::Illusioner => super::illusioner::register(m),
        Family::Illager => super::illager::register_vindicator(m),
        Family::Equine => super::equine::register(m),
        Family::Phantom => super::phantom::register(m),
        Family::Piglin => match m.species() {
            Species::Piglin => super::piglin::register_piglin(m),
            Species::PiglinBrute => super::piglin::register_brute(m),
            Species::Hoglin => super::piglin::register_hoglin(m),
            _ => super::piglin::register_zoglin(m),
        },
        Family::Enderman => super::enderman::register(m),
        Family::Cube => super::cube::register(m),
        Family::Guardian => super::guardian::register(m),
        Family::Shulker => super::shulker::register(m),
        Family::Vex => super::vex::register(m),
        Family::Ravager => super::ravager::register(m),
        Family::Wither => super::wither::register(m),
        Family::Allay => super::allay::register(m),
        Family::Villager => super::villager::register(m),
        Family::Trader => super::trader::register(m),
        Family::Breeze => super::breeze::register(m),
        Family::Sniffer => super::sniffer::register(m),
        Family::HappyGhast => super::happy_ghast::register(m),
        Family::Warden => super::warden::register(m),
        Family::Creaking => super::creaking::register(m),
        Family::Nautilus => super::nautilus::register(m),
        Family::Strider => super::strider::register(m),
        Family::Bat => super::bat::register(m),
        Family::Bee => super::bee::register(m),
        Family::Panda => super::panda::register(m),
        Family::PolarBear => super::polar_bear::register(m),
    }
    // FloatGoal's constructor lets the navigation float, as do the constructors of these brain-driven and flying mobs. A floater rises 0.04 a tick in Mob.jumpInLiquid, the others 0.3 (the bounce of #542).
    if m.ai.goals.has("Float") || FLOATERS.contains(&m.species()) {
        m.ai.nav.can_float = true;
    }
}
/// The constructor state that reads the body: the phantom's anchor and the axolotl's brain seed.
pub fn register_positioned(m: &mut Mob, base: &EntityBase) {
    match m.species() {
        Species::Phantom => super::phantom::init_home(m, base),
        Species::Axolotl => aquatic::init_brain(m, base),
        _ => {}
    }
}
/// Mob.tick additions that run before the entity tick (cube/creeper fuses, puffing).
fn pre_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.species() == Species::SulfurCube {
        // SulfurCube.tick calls tickFuse before super.tick, outside serverAiStep.
        super::sulfur_cube::tick_fuse(m, base, synced, events);
    }
    if m.species() == Species::Wither && synced.alive() {
        super::wither::steer(m, base, synced.read());
    }
    if m.species() == Species::Breeze {
        super::breeze::tick(m, base, synced.read(), w, events);
    }
    match family(m.species()) {
        Family::Hostile => {
            if m.species() == Species::Creeper {
                hostile::creeper_tick(m, base, synced, events)
            }
        }
        Family::Aquatic => aquatic::tick(m, base, synced.read(), events),
        _ => {}
    }
}
/// Move controls implemented by the species (MoveKind::Custom).
pub fn custom_move_control(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.species() == Species::Drowned {
        return undead::drowned_move_control(m, base, synced, w);
    }
    if m.species() == Species::Ghast {
        return super::nether::ghast_move_control(m, base, w);
    }
    if m.species() == Species::HappyGhast {
        return super::happy_ghast::move_control(m, base, w);
    }
    if m.species() == Species::Phantom {
        return super::phantom::move_control(m, base);
    }
    if family(m.species()) == Family::Guardian {
        return super::guardian::move_control(m, base, synced);
    }
    if m.species() == Species::Vex {
        return super::vex::move_control(m, base);
    }
    match family(m.species()) {
        Family::Aquatic => aquatic::fish_move_control(m, base, synced),
        Family::Cube => super::cube::move_control(m, base, synced, events),
        _ => {}
    }
}
/// A fallback for species without bespoke goals yet: animals stroll and panic, monsters hunt the player in melee.
fn generic(m: &mut Mob) {
    use super::goals::*;
    let hostile = m.hostile();
    let g = &mut m.ai.goals;
    if hostile {
        g.add(1, Float);
        g.add(2, MeleeAttack::new(1.0, false));
        g.add(5, Stroll::avoiding_water(0.8));
        g.add(6, LookAtPlayer::new(8.0));
        g.add(6, RandomLookAround::default());
        m.ai.targets.add(1, HurtByTarget::new());
        m.ai.targets.add(2, NearestTarget::player(true));
    } else {
        if m.kind.species == Species::Goat {
            // GoatAi's idle and core behaviours (the ram and long jump activities are not here): panic 2.0, AnimalMakeLove, tempting with goat_food and baby follow at 1.25, then stroll.
            g.add(0, Float);
            g.add(1, Panic::new(2.0));
            g.add(2, Breed::new(1.0));
            g.add(3, Tempt::new(1.25, m.kind.food.clone(), false));
            g.add(4, FollowParent::new(1.25));
            g.add(5, Stroll::avoiding_water(1.0));
            g.add(6, LookAtPlayer::new(6.0));
            g.add(7, RandomLookAround::default());
            return;
        }
        g.add(0, Float);
        g.add(1, Panic::new(1.25));
        g.add(5, Stroll::avoiding_water(1.0));
        g.add(6, LookAtPlayer::new(6.0));
        g.add(7, RandomLookAround::default());
    }
}
/// Subclasses of `net.minecraft.world.entity.monster.Monster`.
pub fn is_monster(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Zombie
            | S::Husk
            | S::Drowned
            | S::ZombieVillager
            | S::ZombifiedPiglin
            | S::Giant
            | S::Skeleton
            | S::Stray
            | S::Bogged
            | S::Parched
            | S::WitherSkeleton
            | S::Creeper
            | S::Spider
            | S::CaveSpider
            | S::Enderman
            | S::Endermite
            | S::Silverfish
            | S::Witch
            | S::Pillager
            | S::Vindicator
            | S::Evoker
            | S::Illusioner
            | S::Ravager
            | S::Vex
            | S::Piglin
            | S::PiglinBrute
            | S::Zoglin
            | S::Blaze
            | S::Guardian
            | S::ElderGuardian
            | S::Breeze
            | S::Creaking
            | S::Warden
            | S::Wither
    )
}
/// One full entity tick. Returns false when the mob is gone. `Mob.getTarget` / `Mob.setTarget` (`asValidTarget`): a player in creative or spectator mode or in Peaceful is never a mob's target, however the target was set (an alert from another mob included). A `NeutralMob` angry at that player stops being angry (`NeutralMob.updatePersistentAnger`).
fn drop_invalid_player_target(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) {
    if m.ai.target == Some(Who::Player)
        && w.selected_player()
            .is_some_and(|p| p.creative || p.spectator || w.difficulty.base == 0)
    {
        m.set_ai_target(base, synced, w, None);
        if matches!(m.species(), Species::ZombifiedPiglin | Species::IronGolem) {
            super::neutral_anger::stop(m);
            m.ai.forget_hurt_by(m.ai.last_hurt_by_time);
        }
    }
}
/// A tick either completed or paused where its owner must provide a mutable host.
#[derive(Debug)]
pub enum TickProgress {
    Complete(bool),
    Paused(Pause),
}

/// Which half of `LivingEntity.aiStep` to continue after an inside-block collector flush pause.
#[derive(Clone, Copy, Debug)]
pub enum InsideResume {
    /// NoAI mob: continue after `effects_from_blocks` (`freeze_tick` -> `push_entities` -> NoAI steps -> `finish_tick`).
    NoAi,
    /// AI mob: continue after `effects_from_blocks` (`freeze_tick` -> `push_entities` -> AI post-steps -> `finish_tick`).
    AiStep,
}

/// A mob's collected `InsideEffects`, paused so the owning `Game` can flush them with a live level loan before freezing and the rest of `aiStep`.
#[derive(Debug)]
pub struct InsidePause {
    pub mob: u32,
    pub join: EntityKey,
    pub effects: mod_api::InsideEffects,
    temperature: InsideTemperature,
    pub resume: InsideResume,
}

/// A point where the tick needs the owning game before it can continue.
#[derive(Debug)]
pub enum Pause {
    Consumption {
        decision: super::fox::Consumption,
    },
    Drink {
        stack: crate::items::ItemStack,
        resume: DrinkResume,
    },
    Breathing {
        air: AirPause,
        /// `Entity.computeSpeed`, read before the tick moved the mob.
        known_speed: Vec3,
    },
    /// The server found changed equipment before the living AI step.
    Equipment {
        first: sunrise_core::equipment_slot::EquipmentSlot,
    },
    /// A breeding goal or brain behaviour finished its decision. Deliver the action before resuming any later goal, movement or age and love ticks.
    Breeding {
        event: Option<Box<MobEvent>>,
        resume: BreedingResume,
    },
    /// A hit needs its owning level before the tick goes on.
    AfterDamage(DamageResume),
    /// A landing's farmland decision, before its superclass hurt.
    Trample(sunrise_world::block_landing::FarmlandTrample),
    /// A vehicle must propagate the selected fall before this move continues.
    FallToPassengers(super::living::PassengerFall),
    /// A brain was constructed or rebuilt during the tick and needs the owning game to fire `register_behaviors` with a scoped `ServerHost`.
    RegisterBehaviors {
        stage: BrainStage,
    },
    /// The mob's `InsideEffects` collector is ready to flush against the live level.
    InsideEffects(InsidePause),
    /// `LivingEntity.updatingUsingItem` raised this tick's spear stabs. `LivingEntity.stabAttack` hurts and pushes each target and slows the attacker (`causeExtraKnockback`) before `aiStep` moves it, so the owner settles them before resuming. They are the last `events` of the tick's events; the ones before them (the base tick's sounds, a leash break) keep their usual delivery.
    Stab {
        events: usize,
    },
}

/// Where a mob tick paused for staged `register_behaviors`.
#[derive(Clone, Copy, Debug)]
pub enum BrainStage {
    /// Brain was just built or rebuilt before running its brain tick.
    BeforeBrain,
    /// Villager brain refreshed itself during `villager::tick_brain`.
    AfterVillagerBrain,
    /// A brain was rebuilt during `AgeableMob.aiStep` (`age_boundary_reached`).
    AfterAgeBoundary { no_ai: bool, after_water: bool },
}

/// The remainder of the mob tick after a drink finishes on its owning level.
#[derive(Debug)]
pub enum DrinkResume {
    Trader,
    Witch,
}

#[derive(Debug)]
pub struct BreedingResume {
    phase: BreedingPhase,
}

#[derive(Debug)]
enum BreedingPhase {
    Goal(super::goals::GoalBreed),
    Brain(super::animal_brain::BrainBreed),
}

#[derive(Debug)]
pub struct DamageResume {
    join: EntityKey,
    tail: DamageTail,
}

#[derive(Debug)]
enum DamageTail {
    Base {
        next: BaseStage,
        known_speed: Vec3,
    },
    Ai {
        next: AiStage,
        no_ai: bool,
    },
    BeeServerAi {
        next: super::bee::ServerAiStage,
    },
    /// The caller's movement slot holds the exact travel or goal stage.
    Movement,
}

#[derive(Debug)]
enum AiStage {
    BlockWalk,
    ResumeBlockWalk(Box<MobBlockWalk>),
    Freeze,
    Push,
    PushTail(PushPhase),
    AfterPush,
    AfterWater,
    DolphinHop,
    Finish,
}

#[derive(Debug)]
struct PushPhase {
    targets: Vec<super::world::PushTarget>,
    player_before_hurt: Option<([i32; 4], u32)>,
}

#[derive(Debug)]
enum BaseStage {
    AfterBurn,
    AfterVoid,
    Air,
    Effects,
    EffectCountdown(EffectPass),
    Finish,
}

enum AiPause {
    Movement(MovementPhase),
    Breed(Box<MobEvent>, BreedingPhase),
    BeeDamage(super::bee::ServerAiStage),
    RegisterBehaviors(BrainStage),
}

fn goal_pause_to_ai(phase: SelectorPhase, pause: super::goals::GoalPause) -> AiPause {
    match pause {
        super::goals::GoalPause::Movement(pause) => {
            AiPause::Movement(MovementPhase::Goal(phase, pause))
        }
        super::goals::GoalPause::Breed(event, pause) => {
            AiPause::Breed(event, BreedingPhase::Goal(pause))
        }
    }
}

#[derive(Debug)]
enum SelectorPhase {
    Targets,
    Goals,
}

#[derive(Debug)]
enum MovementPhase {
    Goal(SelectorPhase, super::goals::GoalMovementPause),
    Travel(super::living::TravelPause),
}

/// A suspended move and the tick state needed once the move finishes.
#[derive(Debug)]
pub struct MobMovement {
    phase: MovementPhase,
}

fn pause_movement(
    _m: &Mob,
    base: &EntityBase,
    movement: &mut Option<MobMovement>,
    phase: MovementPhase,
) -> TickProgress {
    let travel = match &phase {
        MovementPhase::Goal(_, goal) => &goal.movement,
        MovementPhase::Travel(travel) => travel,
    };
    use super::living::MovementAction;
    let pause = match travel.action() {
        MovementAction::Trample(trample) => Pause::Trample(trample),
        MovementAction::SettleHit => Pause::AfterDamage(DamageResume {
            join: base.key(),
            tail: DamageTail::Movement,
        }),
        MovementAction::Passengers(fall) => Pause::FallToPassengers(fall),
    };
    *movement = Some(MobMovement { phase });
    TickProgress::Paused(pause)
}

/// A mob's air update, decided and waiting for its owner to ask the mods: the entity it concerns, and what was decided.
#[derive(Debug)]
pub struct AirPause {
    pub mob: u32,
    pub step: AirStep,
    join: EntityKey,
    damage: AirDamage,
}

/// What a mob that runs out of air takes, and how it shows.
#[derive(Clone, Copy, Debug)]
enum AirDamage {
    /// `LivingEntity.baseTick`: drowning, with bubbles and a teleport after the hurt.
    Generic,
    /// `WaterAnimal.handleAirSupply`: drowning, without bubbles.
    Drown,
    /// `Axolotl` and `Nautilus.handleAirSupply`: drying out.
    DryOut,
}

impl AirPause {
    /// Whether the mob is still the live one the air was decided for, with the air and maximum the decision read. Otherwise the update is refused.
    pub fn still_valid(&self, m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> bool {
        base.id.get() == self.mob
            && base.key() == self.join
            && !base.is_removed()
            && synced.pending_removal().is_none()
            && synced.alive()
            && synced.air() == self.step.air
            && m.max_air_supply() == self.step.max
    }
}

/// Run a whole mob tick when no owning-host pause is needed by the caller: the mods are not asked about its air, and a fox consumes without a host. Stabs are left in `events` for the caller, after the tick.
pub fn tick(
    t: &mut MobTurn<'_>,
    old_pos: Vec3,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    run_hostless(t, old_pos, None, w, level, events)
}

/// [`tick`] for a body a client predicts: `start` is its pre-motion pose (`setOldPosAndRot`), which the tick's history and animation read instead of the moved body.
pub fn drive(
    t: &mut MobTurn<'_>,
    old_pos: Vec3,
    start: OldLiving,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    run_hostless(t, old_pos, Some(start), w, level, events)
}

fn run_hostless(
    t: &mut MobTurn<'_>,
    old_pos: Vec3,
    start: Option<OldLiving>,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    let (m, base, synced) = (&mut *t.mob, &mut *t.base, &mut *t.synced);
    let mut progress = tick_until_pause(m, base, synced, old_pos, start, w, level, events, None);
    loop {
        progress = match progress {
            TickProgress::Complete(kept) => return kept,
            TickProgress::Paused(pause) => {
                settle_hostless(m, base, synced, w, level, events, pause, start)
            }
        };
    }
}

/// How far [`tick_until_stab`] ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UntilStab {
    /// The whole tick ran: whether the mob stays.
    Complete(bool),
    /// It stopped after `LivingEntity.updatingUsingItem` raised stabs: they are the last `events` of the events, and [`resume_hostless_after_stab`] finishes the tick.
    Stabbed { events: usize },
}

/// [`tick`], stopping at [`Pause::Stab`] so the caller settles the stabs in `events` before the mob moves.
pub fn tick_until_stab(
    t: &mut MobTurn<'_>,
    old_pos: Vec3,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> UntilStab {
    let (m, base, synced) = (&mut *t.mob, &mut *t.base, &mut *t.synced);
    let mut progress = tick_until_pause(m, base, synced, old_pos, None, w, level, events, None);
    loop {
        progress = match progress {
            TickProgress::Complete(kept) => return UntilStab::Complete(kept),
            TickProgress::Paused(Pause::Stab { events }) => return UntilStab::Stabbed { events },
            TickProgress::Paused(pause) => {
                settle_hostless(m, base, synced, w, level, events, pause, None)
            }
        };
    }
}

/// Finish a hostless tick that [`tick_until_stab`] stopped at its stabs: none of it runs if settling them removed the mob.
pub fn resume_hostless_after_stab(
    t: &mut MobTurn<'_>,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    let (m, base, synced) = (&mut *t.mob, &mut *t.base, &mut *t.synced);
    let mut progress = resume_after_stab(m, base, synced, w, level, events, None);
    loop {
        progress = match progress {
            TickProgress::Complete(kept) => return kept,
            TickProgress::Paused(pause) => {
                settle_hostless(m, base, synced, w, level, events, pause, None)
            }
        };
    }
}

/// Settle one pause a hostless tick can reach, without an owning host, and run on to the next. `start` is the pose a client prediction carries through the tick, `None` on the server.
fn settle_hostless(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause: Pause,
    start: Option<OldLiving>,
) -> TickProgress {
    match pause {
        Pause::Stab { .. } => resume_after_stab_at(m, base, synced, w, level, events, None, start),
        Pause::Consumption { decision } => {
            super::fox::apply_consumption(&decision, w, m, base, synced, events);
            resume_after_consumption_at(m, base, synced, w, level, events, None, start)
        }
        Pause::Breathing { air, known_speed } => {
            let breath = Some(air.step.vanilla);
            resume_after_breathing_at(
                m,
                base,
                synced,
                w,
                level,
                events,
                air,
                known_speed,
                breath,
                None,
                start,
            )
        }
        Pause::Drink { stack, resume } => {
            // The hostless probe runs the same drink's built-in behaviour.
            if stack.potion().unwrap_or(&stack.item) == "minecraft:healing" {
                m.heal(base, synced, w.loop_context, &|| w.side.hit_reads(), 4.0);
            }
            if let Some(effect) = drink_potion_effect(&stack) {
                m.add_effect_instance(synced, crate::brewing::namespaced(effect.id), effect);
            }
            if &*stack.item == "minecraft:milk_bucket" {
                m.apply_consume_effect(synced, &crate::items::ConsumeEffect::ClearAllEffects);
            }
            m.extra.set_main_hand_stack(None);
            resume_after_drink_at(m, base, synced, w, level, events, resume, None, start)
        }
        Pause::AfterDamage(resume) => {
            resume_after_damage_at(m, base, synced, w, level, events, resume, None, start)
        }
        Pause::Equipment { .. }
        | Pause::Trample(_)
        | Pause::FallToPassengers(_)
        | Pause::RegisterBehaviors { .. }
        | Pause::Breeding { .. } => unreachable!("a hostless tick cannot reach this pause"),
        Pause::InsideEffects(_) => unreachable!("hostless inside-block flush cannot pause"),
    }
}

/// Stop when the living tick needs the owning game. A suspended travel or goal leaves its continuation in the caller's movement slot.
pub fn tick_until_consumption(
    t: &mut MobTurn<'_>,
    old_pos: Vec3,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: &mut Option<MobMovement>,
) -> TickProgress {
    tick_until_pause(
        t.mob,
        t.base,
        t.synced,
        old_pos,
        None,
        w,
        level,
        events,
        Some(movement),
    )
}

/// `Entity.computeSpeed`: what the body moved since `old_pos`, its previous tick's position.
pub fn known_speed(base: &EntityBase, old_pos: Vec3) -> Vec3 {
    base.position().subtract(old_pos)
}

fn tick_until_pause(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    old_pos: Vec3,
    start: Option<OldLiving>,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    // ServerLevel.tick checks despawning before ticking the entity.
    if !check_despawn(m, base, synced.read(), w) {
        synced.mark_removed(RemovalReason::Discarded);
        return TickProgress::Complete(false);
    }
    // Entity.commonTick: `invulnerableTime` counts down before setOldPosAndRot.
    if m.invulnerable_time > 0 {
        m.invulnerable_time -= 1;
    }
    let known_speed = known_speed(base, old_pos);
    face_body_to_yaw(m, base);
    if start.is_none() {
        m.snap_server_old(base);
    }
    m.previous_swell = m.swell;
    m.anim.begin_tick();
    super::camel::tick_age(m, base, w.game_time);
    m.ai.seen_cache.clear();
    super::creaking::check_protection(m, base, synced, w);
    drop_invalid_player_target(m, base, synced.read(), w);
    // Mob.tick pre-update hooks (Creeper.tick swells before super.tick).
    pre_tick(m, base, synced, w, events);
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    if m.species() == Species::ZombieVillager {
        // ZombieVillager.tick counts the cure down before super.tick, with or without AI (NoAI only skips serverAiStep).
        super::zombie_villager::step(
            m,
            &mut Cx {
                base: &mut *base,
                synced: &mut *synced,
                w,
                level,
                events,
            },
        );
    }
    super::warden::pre_tick(m, base, synced.read(), w, events);
    if m.species() == Species::Strider {
        super::strider::pre_tick(m, base, synced.read(), w, events);
    }
    let progress = base_tick(m, base, synced, w, level, events);
    finish_base_progress(
        m,
        base,
        synced,
        w,
        level,
        events,
        progress,
        known_speed,
        movement,
        start,
    )
}

fn finish_base_progress(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    progress: BaseTick,
    known_speed: Vec3,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    match progress {
        BaseTick::Done => after_base_tick(
            m,
            base,
            synced,
            w,
            level,
            events,
            known_speed,
            movement,
            start,
        ),
        BaseTick::Air(air) => TickProgress::Paused(Pause::Breathing { air, known_speed }),
        BaseTick::AfterDamage { next } => TickProgress::Paused(Pause::AfterDamage(DamageResume {
            join: base.key(),
            tail: DamageTail::Base { next, known_speed },
        })),
    }
}

/// Resume a mob after its owner asked `living_breathe`: apply `breath` to the air that was decided on (`None`: the answer was refused, the air stays), then the rest of the base tick and the tick.
pub fn resume_after_breathing(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    air: AirPause,
    known_speed: Vec3,
    breath: Option<Breath>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_breathing_at(
        m,
        base,
        synced,
        w,
        level,
        events,
        air,
        known_speed,
        breath,
        movement,
        None,
    )
}

fn resume_after_breathing_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    air: AirPause,
    known_speed: Vec3,
    breath: Option<Breath>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    if let Some(breath) = breath {
        finish_air(
            m, base, synced, w, level, events, air.step, air.damage, breath,
        );
    }
    let progress = if m.hurt_needs_owner() && movement.is_some() {
        BaseTick::AfterDamage {
            next: BaseStage::Effects,
        }
    } else {
        continue_base_tick(m, base, synced, w, level, events, BaseStage::Effects)
    };
    finish_base_progress(
        m,
        base,
        synced,
        w,
        level,
        events,
        progress,
        known_speed,
        movement,
        start,
    )
}

/// Continue the exact tick site after the owning game settled the hit.
pub(super) fn resume_after_damage(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    resume: DamageResume,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_damage_at(m, base, synced, w, level, events, resume, movement, None)
}

fn resume_after_damage_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    resume: DamageResume,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    if base.key() != resume.join {
        return TickProgress::Complete(true);
    }
    hurt_teleports(m, base, synced, w, events);
    match resume.tail {
        DamageTail::Base { next, known_speed } => {
            let progress = continue_base_tick(m, base, synced, w, level, events, next);
            finish_base_progress(
                m,
                base,
                synced,
                w,
                level,
                events,
                progress,
                known_speed,
                movement,
                start,
            )
        }
        DamageTail::Ai { next, no_ai } => continue_ai_tail(
            m,
            base,
            synced,
            w,
            level,
            events,
            no_ai,
            movement.is_some(),
            next,
            start,
        ),
        DamageTail::BeeServerAi { next } => {
            let progress = match bee_server_ai_step(m, base, synced, w, level, events, next) {
                ControlFlow::Continue(()) => {
                    ai_step_after_server_ai(m, base, synced, w, level, events, movement.is_some())
                }
                ControlFlow::Break(next) => ControlFlow::Break(AiPause::BeeDamage(next)),
            };
            finish_ai_progress(m, base, synced, w, level, events, movement, progress, start)
        }
        DamageTail::Movement => resume_movement(
            m,
            base,
            synced,
            w,
            level,
            movement.expect("a game-owned movement returned for a hurt"),
            events,
        ),
    }
}

/// Update item use and detect equipment changes after `Entity.baseTick`.
fn after_base_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    known_speed: Vec3,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if m.impulse_grace_time > 0 {
        m.impulse_grace_time -= 1;
    }
    if m.species() == Species::Rabbit {
        super::rabbit::base_tick(m, base, synced.read());
    }
    if !synced.alive() && m.death_time >= super::creaking::death_limit(m) {
        // Creaking.tickDeath: a heart's creaking crumbles away.
        if super::creaking::is_creaking(m) && super::creaking::tearing_down(m) {
            super::creaking::tear_down(m, base, synced, events);
        }
        return TickProgress::Complete(false);
    }
    // LivingEntity.tick: updatingUsingItem, the stab of a spear in use.
    if synced.alive() {
        let from = events.len();
        super::spear_use::update_using_item(m, base, w, known_speed, events);
        if events.len() > from {
            return TickProgress::Paused(Pause::Stab {
                events: events.len() - from,
            });
        }
    }
    after_stab(m, base, synced, w, level, events, movement, start)
}

/// Continue `LivingEntity.tick` after `updatingUsingItem`, once its stabs are settled. A callback while settling them (an `EntityMount` of a dismounted target) may have discarded the attacker: then the tick ends there.
pub(super) fn resume_after_stab(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_stab_at(m, base, synced, w, level, events, movement, None)
}

fn resume_after_stab_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    after_stab(m, base, synced, w, level, events, movement, start)
}

/// `LivingEntity.tick` after `updatingUsingItem`: a wandering trader's drink, then the rest.
fn after_stab(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if synced.alive()
        && m.species() == Species::WanderingTrader
        && let Some(stack) = super::trader::tick_drink(m, base, events)
    {
        return TickProgress::Paused(Pause::Drink {
            stack,
            resume: DrinkResume::Trader,
        });
    }
    after_using_item(m, base, synced, w, level, events, movement, start)
}

fn after_using_item(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    // LivingEntity.tick -> detectEquipmentUpdates, before the sleep check and aiStep.
    if movement.is_some()
        && !base.is_removed()
        && synced.pending_removal().is_none()
        && w.loop_context.side() == LoopSide::Server
        && let Some(items) = w.items
        && let Some(first) =
            super::finalize::detect_equipment_updates(m, base, w.attributes, items, || {
                mod_api::__private::enabled_listened(mod_api::HookId::LivingEquipmentChange)
            })
    {
        return TickProgress::Paused(Pause::Equipment { first });
    }
    resume_after_equipment_at(m, base, synced, w, level, events, movement, start)
}

/// Continue `finish_server_ai_step` after the owning game flushed staged `register_behaviors` for a freshly built or rebuilt brain.
pub(super) fn resume_after_register_behaviors(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    stage: BrainStage,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    let pause_owner = movement.is_some();
    if let BrainStage::AfterAgeBoundary { no_ai, after_water } = stage {
        let next = if after_water {
            AiStage::Finish
        } else {
            AiStage::AfterWater
        };
        return continue_ai_tail(
            m,
            base,
            synced,
            w,
            level,
            events,
            no_ai,
            pause_owner,
            next,
            None,
        );
    }
    let progress = match finish_server_ai_step_from(
        m,
        base,
        synced,
        w,
        level,
        events,
        Some(stage),
        pause_owner,
        pause_owner,
    ) {
        ControlFlow::Continue(()) => {
            ai_step_after_server_ai(m, base, synced, w, level, events, pause_owner)
        }
        ControlFlow::Break(next) => ControlFlow::Break(next),
    };
    finish_ai_progress(m, base, synced, w, level, events, movement, progress, None)
}

/// Continue without redoing base tick, item use or equipment detection.
pub(super) fn resume_after_equipment(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_equipment_at(m, base, synced, w, level, events, movement, None)
}

fn resume_after_equipment_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    super::sulfur_cube::adopt_body(m);
    let sleep_answer = m
        .extra
        .villager
        .as_deref_mut()
        .and_then(|e| e.may_continue_sleeping.take());
    // LivingEntity.tick checks the bed even for mobs without AI.
    if super::villager::sleeping(m)
        && !sleep_answer.unwrap_or_else(|| {
            super::villager::sleeping_pos(m)
                .is_some_and(|p| w.has_tag("minecraft:beds", w.block_name(p[0], p[1], p[2])))
        })
    {
        super::villager::stop_sleeping(m, base, w, events);
    }
    // Fox.aiStep consumes before its super.aiStep, so the hook and its RNG precede goals, travel and block effects at the resumed position.
    if m.species() == Species::Fox
        && !synced.no_ai()
        && let Some(decision) =
            super::fox::ai_step_until_consumption(m, base, synced.read(), w, events)
    {
        return TickProgress::Paused(Pause::Consumption { decision });
    }
    ai_and_finish_tick_at(m, base, synced, w, level, events, movement, start)
}

/// Resume a fox after its item effect, before the living AI/movement step.
pub fn resume_after_consumption(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_consumption_at(m, base, synced, w, level, events, movement, None)
}

fn resume_after_consumption_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    super::fox::before_living_ai_step(m, synced.read(), w);
    ai_and_finish_tick_at(m, base, synced, w, level, events, movement, start)
}

/// Resume the exact tick site after `finishUsingItem` or a witch's potion.
pub(super) fn resume_after_drink(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    resume: DrinkResume,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    resume_after_drink_at(m, base, synced, w, level, events, resume, movement, None)
}

fn resume_after_drink_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    resume: DrinkResume,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    match resume {
        DrinkResume::Trader => after_using_item(m, base, synced, w, level, events, movement, start),
        DrinkResume::Witch => {
            super::witch::after_drink(m, base, events);
            let progress = ai_step(m, base, synced, w, level, events, movement.is_some());
            finish_ai_progress(m, base, synced, w, level, events, movement, progress, start)
        }
    }
}

/// The built-in status effect on either specialty drink's potion contents.
pub fn drink_potion_effect(
    stack: &crate::items::ItemStack,
) -> Option<crate::effects::EffectInstance> {
    let effect = match stack.potion().unwrap_or(&stack.item) {
        "minecraft:water_breathing" => "water_breathing",
        "minecraft:fire_resistance" => "fire_resistance",
        "minecraft:swiftness" => "speed",
        "minecraft:invisibility" => "invisibility",
        _ => return None,
    };
    Some(crate::effects::EffectInstance::new(effect, 3600, 0))
}

#[cfg(test)]
fn ai_and_finish_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
) -> TickProgress {
    ai_and_finish_tick_at(m, base, synced, w, level, events, movement, None)
}

fn ai_and_finish_tick_at(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    start: Option<OldLiving>,
) -> TickProgress {
    // `AbstractFish.aiStep` runs before `LivingEntity.aiStep`, so even NoAI fish flop before travel.
    super::aquatic::abstract_fish_ai_step(m, base, synced, events);
    if super::creaking::is_creaking(m) {
        super::creaking::update(m, base, synced.read(), w, events);
    }
    if synced.no_ai() {
        update_fall_flying(m, base, synced, w, events);
        reset_effect_fall_distance(m, base);
        // Mob.aiStep still runs without AI: tagged mobs can burn, endermites age.
        burn_undead(m, base, synced, w, events);
        if m.species() == Species::Endermite {
            super::hostile::endermite_lifetime(m, synced);
        }
        // AbstractHorse.aiStep (it overrides LivingEntity.aiStep, which NoAI doesn't skip) and AbstractHorse.tick: a NoAI horse still swishes its tail before super.aiStep, then heals, grazes and runs its stand counter and animations.
        let horse = super::equine::is_equine(m.species())
            && !super::camel::is_camel(m.species())
            && !super::llama::is_llama(m.species());
        if horse {
            super::equine::tail_tick(m);
        }
        // Guardian.aiStep keeps the air and flops on land before its super.aiStep.
        if matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
            super::guardian::ai_step(m, base, synced, w, events);
        }
        // LivingEntity.aiStep: without AI there is no serverAiStep and no travel, but the motion below 0.003 is still dropped, the block walk and freezing still run, and pushEntities still runs, so a NoAI mob pushes what it overlaps (and is pushed back by its own push).
        drop_tiny_motion(m, base);
        let progress = ridden_without_ai(m, base, synced, w, level, events, movement.is_some());
        return finish_ai_progress(m, base, synced, w, level, events, movement, progress, start);
    }
    // Witch.aiStep drinks before super.aiStep; resume at the following magic roll.
    if m.species() == Species::Witch {
        let far = m
            .target_info(w)
            .is_some_and(|t| t.position.distance_squared(base.position()) > 121.0);
        if let Some(stack) = super::witch::ai_step_until_drink(
            m,
            base,
            synced.read(),
            events,
            far,
            level.damage_tags(),
        ) {
            return TickProgress::Paused(Pause::Drink {
                stack,
                resume: DrinkResume::Witch,
            });
        }
    }
    let progress = ai_step(m, base, synced, w, level, events, movement.is_some());
    finish_ai_progress(m, base, synced, w, level, events, movement, progress, start)
}

/// Resume the rest of the selector or brain, then movement and the rest of this tick.
pub(super) fn resume_after_birth(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    resume: BreedingResume,
    movement: &mut Option<MobMovement>,
) -> TickProgress {
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    let progress = match resume.phase {
        BreedingPhase::Goal(goal) => {
            let paused = {
                let BorrowedGoalSelectors { mob, goals, .. } = &mut BorrowedGoalSelectors::new(m);
                goals.resume_after_birth(
                    mob,
                    &mut Cx {
                        base: &mut *base,
                        synced: &mut *synced,
                        w,
                        level,
                        events,
                    },
                    goal,
                )
            };
            if let Some(pause) = paused {
                ControlFlow::Break(goal_pause_to_ai(SelectorPhase::Goals, pause))
            } else if base.is_removed() || synced.pending_removal().is_some() {
                return TickProgress::Complete(false);
            } else {
                match finish_server_ai_step_from(
                    m, base, synced, w, level, events, None, true, true,
                ) {
                    ControlFlow::Continue(()) => {
                        ai_step_after_server_ai(m, base, synced, w, level, events, true)
                    }
                    ControlFlow::Break(pause) => ControlFlow::Break(pause),
                }
            }
        }
        BreedingPhase::Brain(brain) => {
            if let Some((event, resume)) =
                super::animal_brain::resume_after_birth(m, base, synced, w, level, events, brain)
            {
                ControlFlow::Break(AiPause::Breed(event, BreedingPhase::Brain(resume)))
            } else {
                match server_ai_controls(m, base, synced, w, level, events, false) {
                    ControlFlow::Continue(()) => {
                        ai_step_after_server_ai(m, base, synced, w, level, events, true)
                    }
                    ControlFlow::Break(pause) => ControlFlow::Break(pause),
                }
            }
        }
    };
    finish_ai_progress(
        m,
        base,
        synced,
        w,
        level,
        events,
        Some(movement),
        progress,
        None,
    )
}

fn finish_ai_progress(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    movement: Option<&mut Option<MobMovement>>,
    progress: ControlFlow<AiPause>,
    start: Option<OldLiving>,
) -> TickProgress {
    match progress {
        ControlFlow::Continue(()) => {
            start_ai_tail(m, base, synced, w, level, events, movement.is_some(), start)
        }
        ControlFlow::Break(AiPause::Movement(phase)) => pause_movement(
            m,
            base,
            movement.expect("only a game-owned tick pauses movement"),
            phase,
        ),
        ControlFlow::Break(AiPause::Breed(event, phase)) => TickProgress::Paused(Pause::Breeding {
            event: Some(event),
            resume: BreedingResume { phase },
        }),
        ControlFlow::Break(AiPause::BeeDamage(next)) => {
            TickProgress::Paused(Pause::AfterDamage(DamageResume {
                join: base.key(),
                tail: DamageTail::BeeServerAi { next },
            }))
        }
        ControlFlow::Break(AiPause::RegisterBehaviors(stage)) => {
            TickProgress::Paused(Pause::RegisterBehaviors { stage })
        }
    }
}

fn start_ai_tail(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause_damage: bool,
    start: Option<OldLiving>,
) -> TickProgress {
    let no_ai = synced.no_ai();
    let next = AiStage::BlockWalk;
    if pause_damage && m.hurt_needs_owner() {
        return TickProgress::Paused(Pause::AfterDamage(DamageResume {
            join: base.key(),
            tail: DamageTail::Ai { next, no_ai },
        }));
    }
    continue_ai_tail(
        m,
        base,
        synced,
        w,
        level,
        events,
        no_ai,
        pause_damage,
        next,
        start,
    )
}

fn continue_ai_tail(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    no_ai: bool,
    pause_damage: bool,
    mut next: AiStage,
    start: Option<OldLiving>,
) -> TickProgress {
    loop {
        next = match next {
            // `Entity.isAffectedByBlocks` is `!isRemoved() && !noPhysics`: a mob that converted earlier in this tick (`Mob.convertTo` discards it) has no `stepOn` and no block insides.
            AiStage::BlockWalk if base.is_removed() || synced.pending_removal().is_some() => {
                AiStage::Freeze
            }
            AiStage::BlockWalk => {
                if !no_ai || super::equine::controlled(m) {
                    m.apply_effects_from_blocks(base, w, events);
                }
                let mut walk = start_block_walk(m, base, synced, w, level, events, start);
                if pause_damage && m.hurt_needs_owner()
                    || !walk.run(m, base, synced, w, level, events, pause_damage)
                {
                    AiStage::ResumeBlockWalk(Box::new(walk))
                } else {
                    let effects = std::mem::take(&mut walk.effects);
                    if pause_damage && effects.needs_live_owner() {
                        return TickProgress::Paused(Pause::InsideEffects(InsidePause {
                            mob: base.id.get(),
                            join: base.key(),
                            effects,
                            temperature: walk.temperature,
                            resume: if no_ai {
                                InsideResume::NoAi
                            } else {
                                InsideResume::AiStep
                            },
                        }));
                    }
                    flush_mob_inside_hostless(m, base, synced, w, level, events, effects);
                    walk.temperature.finish(m, base, synced.read(), w, events);
                    AiStage::Freeze
                }
            }
            AiStage::ResumeBlockWalk(mut walk) => {
                if walk.run(m, base, synced, w, level, events, pause_damage) {
                    let effects = std::mem::take(&mut walk.effects);
                    if pause_damage && effects.needs_live_owner() {
                        return TickProgress::Paused(Pause::InsideEffects(InsidePause {
                            mob: base.id.get(),
                            join: base.key(),
                            effects,
                            temperature: walk.temperature,
                            resume: if no_ai {
                                InsideResume::NoAi
                            } else {
                                InsideResume::AiStep
                            },
                        }));
                    }
                    flush_mob_inside_hostless(m, base, synced, w, level, events, effects);
                    walk.temperature.finish(m, base, synced.read(), w, events);
                    AiStage::Freeze
                } else {
                    AiStage::ResumeBlockWalk(walk)
                }
            }
            AiStage::Freeze => {
                if synced.alive() {
                    freeze_tick(m, base, synced, w, level, events);
                }
                AiStage::Push
            }
            AiStage::Push => {
                push_entities_until_hurt(m, base, synced, w, level, events, pause_damage)
                    .map_or(AiStage::AfterPush, AiStage::PushTail)
            }
            AiStage::PushTail(push) => {
                apply_entity_pushes(
                    m,
                    base,
                    synced.read(),
                    w,
                    events,
                    push.targets,
                    true,
                    push.player_before_hurt,
                );
                AiStage::AfterPush
            }
            AiStage::AfterPush => {
                if no_ai {
                    ageable_step(m, base, synced, w, level, events);
                    animal_step(m, base, synced.read(), events);
                    if m.species() == Species::Chicken {
                        farm::chicken_egg_step(m, base, synced.read(), events);
                    }
                    if m.species() == Species::Allay {
                        super::allay::passive_heal(m, base, synced, w.loop_context, w.side);
                        super::allay::update_duplication_cooldown(m);
                    }
                    // AbstractHorse.aiStep, Camel.tick, Bee.aiStep and WanderingTrader.aiStep have steps without AI.
                    if super::camel::is_camel(m.species())
                        || (super::equine::is_equine(m.species())
                            && !super::llama::is_llama(m.species()))
                    {
                        super::equine::ai_step(m, base, synced, w, events);
                    }
                    if m.species() == Species::Bee {
                        super::bee::ai_step(m, base, w);
                    }
                    if m.species() == Species::WanderingTrader {
                        super::trader::ai_step(m, synced, w);
                    }
                }
                hurt_by_water(m, base, synced, w, level, events);
                if no_ai {
                    hurt_teleports(m, base, synced, w, events);
                }
                AiStage::AfterWater
            }
            AiStage::AfterWater => {
                if no_ai {
                    // These species' own steps also run outside serverAiStep.
                    if m.species() == Species::Ravager {
                        super::ravager::ai_step(m, base, synced.read(), w, events);
                    }
                    if family(m.species()) == Family::Aquatic {
                        aquatic::no_ai_step(m, base, synced, w, events);
                    }
                    super::cube::no_ai_tick(m, base, synced.read(), w, events);
                    if m.species() == Species::Shulker {
                        super::shulker::shell_tick(m, base, synced, w, events);
                    }
                    if m.species() == Species::TraderLlama {
                        super::caravan::trader_llama_tick(m, synced, w);
                    }
                    if m.species() == Species::Fox {
                        super::fox::finish_ai_step(m, base, synced.read(), w, events);
                    }
                    AiStage::Finish
                } else {
                    // Spider.tick: climbing while pressed against a wall.
                    if m.kind.flags.climber {
                        m.climbing = m.ground.horizontal_collision;
                    }
                    ageable_step(m, base, synced, w, level, events);
                    animal_step(m, base, synced.read(), events);
                    burn_undead(m, base, synced, w, events);
                    species_ai_step(m, base, synced, w, level, events)
                }
            }
            AiStage::DolphinHop => {
                aquatic::dolphin_hop(m, base);
                AiStage::Finish
            }
            AiStage::Finish => {
                if pause_damage && m.staged_parts.pending_behaviors.is_some() {
                    return TickProgress::Paused(Pause::RegisterBehaviors {
                        stage: BrainStage::AfterAgeBoundary {
                            no_ai,
                            after_water: true,
                        },
                    });
                }
                return TickProgress::Complete(finish_tick(
                    m, base, synced, w, level, events, start,
                ));
            }
        };
        if pause_damage && m.hurt_needs_owner() {
            return TickProgress::Paused(Pause::AfterDamage(DamageResume {
                join: base.key(),
                tail: DamageTail::Ai { next, no_ai },
            }));
        }
        if pause_damage && m.staged_parts.pending_behaviors.is_some() {
            let after_water = matches!(next, AiStage::Finish);
            return TickProgress::Paused(Pause::RegisterBehaviors {
                stage: BrainStage::AfterAgeBoundary { no_ai, after_water },
            });
        }
    }
}

/// Resume a mob after the owning `Game` flushed its `InsideEffects` collector with a live level loan.
pub(super) fn resume_after_inside_effects(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    paused: InsidePause,
) -> TickProgress {
    let removed = base.is_removed() || synced.pending_removal().is_some();
    if removed || base.id.get() != paused.mob || base.key() != paused.join {
        return TickProgress::Complete(!removed);
    }
    let no_ai = matches!(paused.resume, InsideResume::NoAi);
    paused.temperature.finish(m, base, synced.read(), w, events);
    continue_ai_tail(
        m,
        base,
        synced,
        w,
        level,
        events,
        no_ai,
        true,
        AiStage::Freeze,
        None,
    )
}

/// Resume the exact move, then the remainder of `LivingEntity.aiStep` and the tick.
pub(super) fn resume_movement(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    movement: &mut Option<MobMovement>,
    events: &mut Vec<MobEvent>,
) -> TickProgress {
    let paused = movement.take().expect("the movement pause was stored");
    if base.is_removed() || synced.pending_removal().is_some() {
        return TickProgress::Complete(false);
    }
    let progress = match paused.phase {
        MovementPhase::Travel(travel) => match travel.resume(m, base, synced, w, level, events) {
            ControlFlow::Continue(()) => {
                hurt_teleports(m, base, synced, w, events);
                ControlFlow::Continue(())
            }
            ControlFlow::Break(travel) => {
                ControlFlow::Break(AiPause::Movement(MovementPhase::Travel(travel)))
            }
        },
        MovementPhase::Goal(phase, goal) => {
            let force = goal.force;
            let paused = {
                let BorrowedGoalSelectors {
                    mob,
                    targets,
                    goals,
                } = &mut BorrowedGoalSelectors::new(m);
                let mut cx = Cx {
                    base: &mut *base,
                    synced: &mut *synced,
                    w,
                    level,
                    events,
                };
                let pause_birth = w.asks_live_birth(mob.species());
                let (active, after, breed_active) = match phase {
                    SelectorPhase::Targets => (targets, Some(goals), false),
                    SelectorPhase::Goals => (goals, None, pause_birth),
                };
                if let Some(pause) = active.resume_movement(mob, &mut cx, goal, breed_active) {
                    Some((phase, pause))
                } else if !cx.base.is_removed()
                    && cx.synced.pending_removal().is_none()
                    && let Some(goals) = after
                {
                    // `Mob.serverAiStep` ticks the action selector only after the target selector's last running goal returns.
                    goals
                        .tick_until_pause(mob, &mut cx, force, pause_birth)
                        .map(|pause| (SelectorPhase::Goals, pause))
                } else {
                    None
                }
            };
            if let Some((phase, pause)) = paused {
                ControlFlow::Break(goal_pause_to_ai(phase, pause))
            } else {
                if base.is_removed() || synced.pending_removal().is_some() {
                    return TickProgress::Complete(false);
                }
                let pause_birth = w.asks_live_birth(m.species());
                match finish_server_ai_step_from(
                    m,
                    base,
                    synced,
                    w,
                    level,
                    events,
                    None,
                    true,
                    pause_birth,
                ) {
                    ControlFlow::Continue(()) => {
                        ai_step_after_server_ai(m, base, synced, w, level, events, true)
                    }
                    ControlFlow::Break(pause) => ControlFlow::Break(pause),
                }
            }
        }
    };
    finish_ai_progress(
        m,
        base,
        synced,
        w,
        level,
        events,
        Some(movement),
        progress,
        None,
    )
}

/// The constructors that set `setCanFloat` on a navigation (a floater rises 0.04 a tick, the others 0.3).
const FLOATERS: [Species; 6] = [
    Species::Allay,
    Species::Armadillo,
    Species::Camel,
    Species::Goat,
    Species::Parrot,
    Species::Wither,
];
/// `WebBlock.entityInside` leaves these free of `makeStuckInBlock` (a spider, and a wither always).
const COBWEB_IGNORERS: [Species; 3] = [Species::Spider, Species::CaveSpider, Species::Wither];
/// The mobs whose `Brain.tick` start runs the memory expiry and sensors before their goals.
const BRAIN_START_MOBS: [Species; 3] = [Species::Piglin, Species::PiglinBrute, Species::Hoglin];
/// `playEatingSound` of these plays through `Level.playSound(null, this, ...)`, bound to the animal.
const EATING_SOUND_BOUND: [Species; 3] = [Species::Frog, Species::Goat, Species::Sniffer];
/// `getWalkTargetValue` of `AbstractNautilus`, `Axolotl` and `Creaking`: everywhere alike.
const UNIFORM_WALK_TARGETS: [Species; 4] = [
    Species::Nautilus,
    Species::ZombieNautilus,
    Species::Axolotl,
    Species::Creaking,
];
/// `getWalkTargetValue` of `Enderman`, `Pillager` and `Warden`: every position scores the same.
const UNIFORM_STROLLERS: [Species; 3] = [Species::Enderman, Species::Pillager, Species::Warden];
/// The `Monster`s whose `getWalkTargetValue` ignores the light.
const LIGHT_BLIND_HOSTILES: [Species; 4] = [
    Species::Slime,
    Species::MagmaCube,
    Species::Ghast,
    Species::Phantom,
];
/// `Silverfish.tick` and `Endermite.tick`: the body faces `yRot` before the tick's AI turns it.
pub fn face_body_to_yaw(m: &mut Mob, base: &EntityBase) {
    if matches!(m.species(), Species::Silverfish | Species::Endermite) {
        m.body_yaw = base.yaw;
    }
}
/// `Mob.tickHeadTurn` as a client replica runs it, `face_body_to_yaw` first; see [`body_control`] for the result.
pub fn client_body_control(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn super::MobRides,
    old: OldLiving,
) -> Option<bool> {
    face_body_to_yaw(m, base);
    body_control(m, base, synced, rides, old)
}
/// The species' `BodyRotationControl.clientTick` from `old`: `None` for a `Mannequin`, else whether the owner must set its old body yaw to 0.
fn body_control(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn super::MobRides,
    old: OldLiving,
) -> Option<bool> {
    if m.species() == Species::Mannequin {
        return None;
    }
    if !synced.alive() {
        return Some(false);
    }
    Some(match m.species() {
        Species::Phantom => {
            m.head_yaw = m.body_yaw;
            m.body_yaw = base.yaw;
            false
        }
        Species::HappyGhast => {
            if super::equine::is_vehicle(m, base.id.get(), rides) {
                m.head_yaw = base.yaw;
                m.body_yaw = m.head_yaw;
            }
            m.body_rotation_tick(base, old)
        }
        Species::Creaking if !super::creaking::can_move(m) => false,
        Species::Armadillo if super::armadillo::scared(m) => false,
        Species::Camel | Species::CamelHusk if super::camel::refuse_to_move(m, base) => false,
        _ => m.body_rotation_tick(base, old),
    })
}

/// The pose a tick's walk, body turn and animation read: a client prediction's own `start`, else the server's `Mob::server_old`.
fn pose_since(m: &Mob, start: Option<OldLiving>) -> OldLiving {
    start.unwrap_or_else(|| m.server_old())
}

/// Resume the living tick after species AI (and the block walk and freezing in `LivingEntity.aiStep`), before animation. Kept as one continuation so an inline action can regain its owning host and then run the same remaining work, in the original order. `start` is the pose a client prediction carries instead of writing the mob's server mirror.
#[inline]
pub fn finish_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    start: Option<OldLiving>,
) -> bool {
    count_fall_fly_ticks(m, synced.read());
    // LivingEntity.tick: `refreshDirtyAttributes` lowers a health above the new maximum.
    if start.is_none()
        && std::mem::take(&mut m.extra.max_health_dirty)
        && synced.health() > m.attrs.max_health
    {
        synced.set_health(m.attrs.max_health);
    }
    if m.species() == Species::SulfurCube && synced.alive() {
        // SulfurCube.doPush applies the body's contact damage even with NoAI. Player contact keeps its existing player_push route.
        super::sulfur_cube::mob_contacts(m, base, w, events);
    }
    if m.species() == Species::Rabbit {
        super::rabbit::post_tick(m);
    }
    let old = pose_since(m, start);
    // A mannequin keeps the generic turn here until its server tick routes `LivingEntity.tickHeadTurn`.
    if body_control(m, base, synced.read(), w.rides, old).is_none() && synced.alive() {
        m.body_rotation_tick(base, old);
    }
    events.append(&mut m.outbox);
    let old = pose_since(m, start);
    m.update_walk_animation(base, synced.read(), old);
    super::axolotl::tick_animation(m, base, old);
    m.anim.end_tick(m.ai.swinging);
    tick_swing(m);
    if start.is_none() {
        flower_contact_effects(m, base, synced, w);
    }
    // The species' own tick after the living tick, with or without AI.
    match m.species() {
        // CopperGolem.tick: updateWeathering.
        Species::CopperGolem => {
            if let Ok(random) = level.random() {
                super::copper_golem::update_weathering(m, base, synced.read(), w, random, events);
            }
        }
        Species::Strider => super::strider::float(m, base, w),
        Species::Bat => super::bat::tick(m, base),
        Species::Bee => {
            if let Ok(random) = level.random() {
                super::bee::tick(m, random);
            }
        }
        Species::Allay => {
            super::allay::tick(m, base, synced.read(), w, level.damage_tags(), events)
        }
        Species::Panda => super::panda::tick(m, base, synced.read(), w, events),
        Species::Villager => super::villager::tick(m, w.game_time),
        // Vex.tick: gravity off on every tick, AI or not.
        Species::Vex => synced.set_no_gravity(true),
        _ => {}
    }
    if let Ok(random) = level.random() {
        aquatic::school_tick(m, base, w, random);
    }
    // Dolphin.tick: after super.tick, NoAI restores the species maximum.
    if synced.no_ai() && m.species() == Species::Dolphin {
        synced.set_air(m.max_air_supply());
    }
    // TraderLlama.maybeDespawn discards the llama in its aiStep: it leaves the level's entity list in this tick, after the rest of its tick ran.
    !((base.is_removed() || synced.pending_removal().is_some())
        && m.species() == Species::TraderLlama)
}
/// `LivingEntity.aiStep` after `travel`, with or without AI: the block walk (`applyEffectsFromBlocks`), then the freezing and its hurt, both before Whether the mob's box, shrunk by 1e-5, touches powder snow. It lives here, beside `sun_burn_tick`, so a replacement copy of that function can name it.
pub(crate) fn in_powder_snow(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    let b = m.bounds(base).deflate(Vec3::new(1e-5, 1e-5, 1e-5));
    let (min, max) = (b.min_position(), b.max_position());
    for x in min.x.floor() as i32..=max.x.floor() as i32 {
        for y in min.y.floor() as i32..=max.y.floor() as i32 {
            for z in min.z.floor() as i32..=max.z.floor() as i32 {
                if &*w.facts.get(w.world.block(x, y, z)).name == "minecraft:powder_snow" {
                    return true;
                }
            }
        }
    }
    false
}
/// `Entity.isInRain`: rain at the block position, or at the top of the box.
pub(super) fn in_rain(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    let (x, y, z) = (
        base.position().x.floor() as i32,
        base.position().y.floor() as i32,
        base.position().z.floor() as i32,
    );
    let top = (base.position().y + f64::from(m.height())).floor() as i32;
    w.raining_at(x, y, z) || w.raining_at(x, top, z)
}
/// `Animal.aiStep`: age-based love clearing and countdown, following the age step. Both the normal and NoAI paths run it after the age step.
fn animal_step(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    if synced.alive() {
        if m.extra.age != 0 {
            m.extra.in_love = 0;
        }
        if m.extra.in_love > 0 {
            m.extra.in_love -= 1;
            if m.extra.in_love % 10 == 0 {
                // The heart's speed and getRandomX/Y/Z, drawn even on the server.
                let (w, h) = (f64::from(m.width()), f64::from(m.height()));
                let r = &mut m.random;
                let velocity = [
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                    r.next_gaussian() * 0.02,
                ];
                let x = base.position().x + w * (2.0 * r.next_double() - 1.0);
                let y = base.position().y + h * r.next_double() + 0.5;
                let z = base.position().z + w * (2.0 * r.next_double() - 1.0);
                events.push(MobEvent::ParticleAt {
                    kind: "heart",
                    at: [x, y, z],
                    velocity,
                });
            }
        }
    }
}
/// `AgeableMob.aiStep` runs even when `Mob.serverAiStep` is disabled.
fn ageable_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    // AgeableMob.aiStep: a forced age-up's particles (`sendParticles`, so the players are sent them), then the age.
    if m.extra.forced_age_timer > 0 {
        if m.extra.forced_age_timer % 4 == 0 {
            let (w, h) = (f64::from(m.width()), f64::from(m.height()));
            let r = &mut m.random;
            let x = base.position().x + w * (2.0 * r.next_double() - 1.0);
            let y = base.position().y + h * r.next_double() + 0.5;
            let z = base.position().z + w * (2.0 * r.next_double() - 1.0);
            // sendParticles(HAPPY_VILLAGER, x, y, z, 1, 0, 0, 0, 0): exactly there, at rest.
            events.push(MobEvent::LevelParticles {
                kind: "happy_villager",
                at: [x, y, z],
                spread: [0.0; 3],
                speed: 0.0,
                count: 1,
            });
        }
        m.extra.forced_age_timer -= 1;
    }
    // AgeableMob.aiStep: an age counts only for its subclasses (a tadpole counts its own age up, a zombie's baby age never moves). `canAgeUp`: a baby grows unless an age lock holds it; a breeding pause counts down.
    if synced.alive() && super::finalize::ageable(m.species()) {
        if can_age_up(m, synced.read()) {
            let (bw, bh, _) = m.dims();
            // AgeableMob.setAge(getAge() + 1): the crossing is where a species' ageBoundaryReached runs (a goat's and a hoglin's attack damage, a sulfur cube's size), which the age write used to skip.
            let next = m.extra.age + 1;
            super::finalize::set_age(m, base, synced, next, Some(w));
            // setAge at the age boundary: refreshDimensions.
            if m.extra.age >= 0 {
                m.fudge_position_after_size_change(base, w, bw, bh);
                if m.species() == Species::Villager {
                    super::villager_brain::age_boundary_reached(m, base, synced, w, level, events);
                }
                // Turtle.ageBoundaryReached: a grown turtle drops a scute.
                if m.species() == Species::Turtle {
                    events.push(MobEvent::GiftLoot {
                        mob: base.id.get(),
                        table: "minecraft:gameplay/turtle_grow",
                        at: [base.position().x, base.position().y, base.position().z],
                    });
                }
            }
        } else if m.extra.age > 0 {
            m.extra.age -= 1;
        }
    }
    if super::finalize::ageable(m.species()) {
        make_age_locked_particle(m, base, synced.read(), events);
    }
}

/// `LivingEntity.tick` after `aiStep`: the glide's tick count.
fn count_fall_fly_ticks(m: &mut Mob, synced: MobSyncedRef<'_>) {
    m.extra.fall_fly_ticks = if synced.fall_flying() {
        m.extra.fall_fly_ticks + 1
    } else {
        0
    };
}

/// `LivingEntity.aiStep`: both flight effects discard accumulated fall before travel, even when NoAI skips the server AI step.
fn reset_effect_fall_distance(m: &Mob, base: &mut EntityBase) {
    if m.has_effect("minecraft:slow_falling") || m.has_effect("minecraft:levitation") {
        base.fall_distance = 0.0;
    }
}

/// LivingEntity.aiStep (and Mob/AgeableMob/Animal additions).
fn ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause_movement: bool,
) -> ControlFlow<AiPause> {
    if m.species() == Species::Parrot
        && let Ok(random) = level.random()
    {
        super::parrot::ai_step(m, base, synced.read(), w, random, events);
    }
    if m.species() == Species::Fox {
        super::fox::pre_ai_step(m, synced.read());
    }
    // Blaze.aiStep slows the fall before super.aiStep(), so before travel.
    if m.species() == Species::Blaze {
        super::nether::blaze_ai_step(base);
    }
    // AbstractHorse.aiStep: the tail swishes now and then (moveTail).
    if super::equine::is_equine(m.species()) {
        super::equine::tail_tick(m);
    }
    // Monster.aiStep: updateNoActionTime (Raider: always +2).
    if is_monster(m.species())
        && (super::raider::is_raider(m.species()) || super::hostile::magic_value(m, base, w) > 0.5)
    {
        // A Java `int`: past `i32::MAX` it wraps, as there.
        m.ai.no_action_time = m.ai.no_action_time.wrapping_add(2);
    }
    if m.ai.no_jump_delay > 0 {
        m.ai.no_jump_delay -= 1;
    }
    drop_tiny_motion(m, base);
    m.ai.xxa *= 0.98;
    m.ai.zza *= 0.98;
    // LivingEntity.isImmobile, no serverAiStep or input: a stunned ravager, a rearing horse, a paused mob.
    let immobile = super::ai_pause::hold(m, w)
        || (m.species() == Species::Ravager && super::ravager::immobile(m))
        || super::equine::immobile(m)
        || m.species() == Species::Mannequin;
    if matches!(m.species(), Species::Piglin | Species::Hoglin)
        && synced.alive()
        && let Ok(random) = level.random()
    {
        super::piglin::before_goals(m, base, synced.read(), w, random, events);
    }
    if synced.alive() && !immobile {
        server_ai_step(m, base, synced, w, level, events, pause_movement)?;
    } else {
        m.ai.jumping = false;
        m.ai.xxa = 0.0;
        m.ai.zza = 0.0;
    }
    ai_step_after_server_ai(m, base, synced, w, level, events, pause_movement)
}

fn ai_step_after_server_ai(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause_movement: bool,
) -> ControlFlow<AiPause> {
    m.handle_jumping(base, synced, w);
    let input = Vec3::new(
        f64::from(m.ai.xxa),
        f64::from(m.ai.yya),
        f64::from(m.ai.zza),
    );
    update_fall_flying(m, base, synced, w, events);
    reset_effect_fall_distance(m, base);
    if m.rider.is_some_and(|r| r.client) && super::equine::controlled(m) {
        // LivingEntity.travelRidden: the rider's client moves it (handleMoveVehicle), so the server only stops it.
        base.velocity = Vec3::ZERO;
    } else if !(m.species() == Species::Mannequin && synced.immovable()) {
        // Mannequin.isEffectiveAi: an immovable one never travels.
        m.travel_until_pause(base, synced, w, level, input, events, pause_movement)
            .map_break(|travel| AiPause::Movement(MovementPhase::Travel(travel)))?;
        // A fall's hurt (checkFallDamage) teleports at once.
        hurt_teleports(m, base, synced, w, events);
    }
    ControlFlow::Continue(())
}
/// The end of `LivingEntity.aiStep`: a mob that water hurts (an enderman, a blaze, a snow golem) takes 1 drowning damage in water or rain (`isSensitiveToWater`, `isInWaterOrRain`). An enderman's teleport is part of that hurt (`Enderman.hurtServer`), so it happens now, not next tick.
fn hurt_by_water(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.kind.flags.water_sensitive
        && (base.flags.contains(BaseFlags::IN_WATER) || in_rain(m, base, w))
    {
        m.damage(base, synced, level, 1.0, Damage::of(DamageKind::Drown));
        hurt_teleports(m, base, synced, w, events);
    }
}
/// A hurt the mob's own tick deals (`Entity.baseTick`, `tickEffects`, a block's touch or a mod part's queued hurt, freezing, cramming), with the teleport `Enderman.hurtServer` or `Shulker.hurtServer` makes inside it: a second hurt of the same tick draws after the first one's teleport and sees where it landed.
#[cfg(test)]
fn hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
    amount: f32,
    source: Damage,
) {
    m.damage(
        base,
        synced,
        &mut crate::health::TestLevel::new(0).level(),
        amount,
        source,
    );
    hurt_teleports(m, base, synced, w, events);
}
/// The teleport `Enderman.hurtServer` or `Shulker.hurtServer` makes inside a hurt, after the hurt's sound; with or without AI.
fn hurt_teleports(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.has_protected_hurt() {
        return;
    }
    if m.species() == Species::Enderman && m.extra.counter2 > 0 {
        events.append(&mut m.outbox);
        super::enderman::run_pending_teleports(m, base, synced.read(), w, events);
    }
    if m.species() == Species::Shulker && m.extra.flag {
        events.append(&mut m.outbox);
        super::shulker::hurt_teleport(m, base, synced, w, events);
    }
}
impl Mob {
    /// LivingEntity.isPushable (and the push it takes from `Entity.push(Entity)`): bats and shulkers are never moved by others, nor is a mob on a climbable block (`onClimbable`, cached by the last tick), nor a ridden horse (`AbstractHorse.isPushable` is `!isVehicle`).
    pub fn pushable(&self, synced: MobSyncedRef<'_>, id: u32, rides: &dyn super::MobRides) -> bool {
        self.pushable_on(synced, self.on_climbable, id, rides)
    }

    pub(crate) fn pushable_on(
        &self,
        synced: MobSyncedRef<'_>,
        climbable: bool,
        id: u32,
        rides: &dyn super::MobRides,
    ) -> bool {
        let first_passenger = super::equine::is_equine(self.species())
            .then(|| rides.first_passenger(id))
            .flatten();
        self.pushable_with(synced, climbable, first_passenger)
    }

    /// `pushable_on` with the level's first passenger already resolved (only an equine reads it).
    pub(crate) fn pushable_with(
        &self,
        synced: MobSyncedRef<'_>,
        climbable: bool,
        first_passenger: Option<u32>,
    ) -> bool {
        synced.alive()
            && !matches!(self.species(), Species::Bat | Species::Shulker)
            && !climbable
            && (self.species() != Species::Creaking || super::creaking::can_move(self))
            && (self.species() != Species::Warden || !super::warden::digging_or_emerging(self))
            && !(super::equine::is_equine(self.species())
                && super::equine::is_vehicle_with(self, first_passenger))
    }
}
/// LivingEntity.onClimbable for the pusher (Spider.onClimbable: climbing a wall).
fn on_climbable(m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) -> bool {
    m.on_climbable(base, synced, w)
}
/// Evaluates peer pushability live from `live_mobs` when attached, or live climbable state over the seen row on the ordinary mob fast path.
pub(crate) fn peer_pushable(o: &super::Seen, w: &MobWorld) -> bool {
    match w.live_mobs {
        Some(mobs) => mobs.find(o.id).is_some_and(|live| {
            !live.is_removed()
                && live.mob.pushable_on(
                    live.synced,
                    on_climbable(live.mob, live.base, live.synced, w),
                    o.id,
                    w.rides,
                )
        }),
        None => (o.pushable || o.climbable_suppressed_push) && !Mob::seen_on_climbable(o, w),
    }
}
/// `LivingEntity.aiStep`, with or without AI: a mob's motion below 0.003 on an axis stops.
fn drop_tiny_motion(_m: &mut Mob, base: &mut EntityBase) {
    let v = base.velocity;
    base.velocity = Vec3::new(
        if v.x.abs() < 0.003 { 0.0 } else { v.x },
        if v.y.abs() < 0.003 { 0.0 } else { v.y },
        if v.z.abs() < 0.003 { 0.0 } else { v.z },
    );
}
/// LivingEntity.pushEntities: every pushable entity overlapping the box is pushed apart from this one (`doPush(e)` = `e.push(this)`); pushes of other mobs are `Push` events their tick picks up.
#[cfg(test)]
fn push_entities(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    push_entities_until_hurt(m, base, synced, w, level, events, false);
}

fn push_entities_until_hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    can_pause: bool,
) -> Option<PushPhase> {
    m.on_climbable = on_climbable(m, base, synced.read(), w);
    if m.species() == Species::Bat {
        return None;
    }
    let bounds = m.bounds(base);
    // Selection (including the unmounted count) stays fixed across cramming hurt.
    let mut targets = super::world::take_push_targets();
    if let Some(p) = w.selected_player()
        // Entity.push: passengers of the same vehicle never push each other.
        && m.rider.is_none()
        && p.alive
        && !p.spectator
        && p.bounds.intersects(bounds)
    {
        targets.push((Who::Player, p.passenger, None));
    }
    for o in w.others_near(bounds) {
        if o.id != base.id.get() && o.alive && o.bounds.intersects(bounds) && peer_pushable(o, w) {
            targets.push((Who::Mob(o.id), o.passenger, None));
        }
    }
    // EntitySelector.pushableBy(this): the teams' collision rules.
    let own = w.teams.of(Who::Mob(base.id.get()));
    targets.retain(|(who, ..)| crate::scoreboard::pushable_by(own, w.teams.of(*who), true));
    // Cramming: a quarter of the ticks spent with `maxEntityCramming` or more others around that are not riding anything hurts it by 6.
    let limit = w.max_entity_cramming;
    if limit > 0
        && targets.len() as i64 > i64::from(limit) - 1
        && m.random.next_int_bound(4).unwrap_or(1) == 0
        && targets.iter().filter(|t| !t.1).count() as i64 > i64::from(limit) - 1
    {
        m.damage(base, synced, level, 6.0, Damage::of(DamageKind::Cramming));
        // The hurt's own teleport, inside it (#1697).
        hurt_teleports(m, base, synced, w, events);
        if can_pause && m.hurt_needs_owner() {
            targets.retain_mut(|(who, _, join)| match who {
                Who::Mob(id) => {
                    *join = w
                        .live_mobs
                        .and_then(|mobs| mobs.find(*id))
                        .map(|other| other.base.key());
                    join.is_some()
                }
                Who::Player => w.selected_player_identity().is_some(),
            });
            return Some(PushPhase {
                targets,
                player_before_hurt: w.selected_player_identity(),
            });
        }
    }
    apply_entity_pushes(m, base, synced.read(), w, events, targets, false, None);
    None
}

fn apply_entity_pushes(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
    targets: Vec<super::world::PushTarget>,
    resumed: bool,
    player_before_hurt: Option<([i32; 4], u32)>,
) {
    if resumed {
        m.on_climbable = on_climbable(m, base, synced, w);
        if base.flags.contains(BaseFlags::NO_PHYSICS) {
            super::world::give_push_targets(targets);
            return;
        }
    }
    let self_pushable = m.pushable(synced, base.id.get(), w.rides)
        && !super::equine::is_vehicle(m, base.id.get(), w.rides);
    let root = root_vehicle(w, base.id.get());
    for &(who, _, join) in &targets {
        let (at, sleeping, same, pushable) = match who {
            Who::Player => {
                let Some(player) = w.selected_player() else {
                    continue;
                };
                let identity = w.selected_player_identity();
                if resumed && identity != player_before_hurt {
                    continue;
                }
                let same = identity.is_some_and(|(_, id)| root_vehicle(w, id) == root);
                (
                    player.position,
                    player.sleeping,
                    same,
                    !player.remote && player.alive && !player.spectator,
                )
            }
            Who::Mob(id) => {
                let Some(peer) = w.seen(id).filter(|peer| !peer.removed) else {
                    continue;
                };
                let pushable = if let Some(join) = join {
                    let Some(live) = w.live_mobs.and_then(|mobs| mobs.find(id)).filter(|other| {
                        other.base.key() == join && !other.is_removed() && !other.no_physics()
                    }) else {
                        continue;
                    };
                    let climbable = on_climbable(live.mob, live.base, live.synced, w);
                    live.mob.pushable_on(live.synced, climbable, id, w.rides)
                } else {
                    peer_pushable(peer, w)
                };
                (
                    peer.position,
                    peer.sleeping,
                    root_vehicle(w, id) == root,
                    pushable && !peer.is_vehicle,
                )
            }
        };
        // Warden.doPush: touching it angers it, then the push itself.
        if m.species() == Species::Warden {
            super::warden::do_push(m, base, synced, w, who, events);
        }
        // IronGolem.doPush: a monster that is not a creeper becomes its target one time in 20, and the draw is made for those alone, then the push.
        if m.species() == Species::IronGolem
            && let Who::Mob(id) = who
            && w.seen(id).is_some_and(super::golem::golem_prey)
            && m.random.next_int_bound(20).unwrap_or(1) == 0
        {
            m.set_ai_target(base, synced, w, Some(who));
        }
        // doPush calls the other living entity's push; sleeping vetoes both impulses.
        if sleeping {
            continue;
        }
        // Entity.push: passengers of the same vehicle (a rider and its mount among them) never push each other.
        if same {
            continue;
        }
        // Entity.push(Entity) with `this` the other entity.
        let (mut xa, mut za) = (base.position().x - at.x, base.position().z - at.z);
        let mut dd = xa.abs().max(za.abs());
        if dd < f64::from(0.01_f32) {
            continue;
        }
        dd = dd.sqrt();
        xa /= dd;
        za /= dd;
        let pow = (1.0 / dd).min(1.0);
        xa *= pow;
        za *= pow;
        xa *= f64::from(0.05_f32);
        za *= f64::from(0.05_f32);
        // A guest's server-side push never reaches its client (ServerPlayer motion is synced only when hurt): its client pushes it itself.
        if pushable {
            let velocity = [-xa, 0.0, -za];
            if let (Who::Mob(id), Some(join)) = (who, join) {
                events.push(MobEvent::PushJoined {
                    id,
                    key: join,
                    velocity,
                });
            } else {
                events.push(w.route_player_event(MobEvent::Push {
                    target: who,
                    velocity,
                }));
            }
        }
        if self_pushable {
            base.velocity = Vec3::new(base.velocity.x + xa, base.velocity.y, base.velocity.z + za);
        }
    }
    super::world::give_push_targets(targets);
}
/// `Mob.aiStep` -> `Mob.burnUndead`: mobs in `minecraft:burn_in_daylight` can burn in daylight even with `NoAI`.
fn burn_undead(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if w.entity_tag_bit(&m.kind, crate::items::EntityTypeTags::BURN_IN_DAYLIGHT)
        && synced.alive()
        && sun_burn_tick(m, base, w)
    {
        if m.item_by_slot(m.sun_protection_slot()).is_some() {
            events.push(MobEvent::SunProtectionWear { mob: base.id.get() });
        } else {
            m.ignite_for_ticks(base, synced, 160);
        }
    }
}
/// `Mob.isSunBurnTick`: whether the sun reaches a mob that burns in daylight this tick. On `true` the caller applies the exposure, which may wear its protective equipment instead of igniting it (`burn_undead`). A native mod answers here through `[[native.mixin]]`, where a Java mod's mixin on `isSunBurnTick` spares one mob from the sun (#4678).
#[sunrise_mod_api_macros::replaceable]
fn sun_burn_tick(m: &mut Mob, base: &EntityBase, w: &MobWorld) -> bool {
    // Mob.isSunBurnTick: the monsters_burn attribute, not the sky darkness.
    let monsters_burn = w
        .env_bool(&super::world::MONSTERS_BURN, base.position())
        .unwrap_or(w.monsters_burn);
    if m.extra.client_side || !monsters_burn {
        return false;
    }
    let (x, y, z) = (
        base.position().x.floor() as i32,
        m.eye_y(base).floor() as i32,
        base.position().z.floor() as i32,
    );
    let br = w.brightness(x, y, z);
    let wet = base.flags.contains(BaseFlags::IN_WATER)
        || in_rain(m, base, w)
        || in_powder_snow(m, base, w)
        || m.was_in_powder_snow;
    br > 0.5 && m.random.next_float() * 30.0 < (br - 0.4) * 2.0 && !wet && w.can_see_sky(x, y, z)
}
// Keep the actual selectors (including partially updated goal state) attached to their mob even when a goal callback unwinds. Drop does not invoke goal code.
struct BorrowedGoalSelectors<'a> {
    mob: &'a mut Mob,
    targets: GoalSelector,
    goals: GoalSelector,
}

impl<'a> BorrowedGoalSelectors<'a> {
    fn new(mob: &'a mut Mob) -> Self {
        Self {
            targets: std::mem::take(&mut mob.ai.targets),
            goals: std::mem::take(&mut mob.ai.goals),
            mob,
        }
    }
}

impl Drop for BorrowedGoalSelectors<'_> {
    fn drop(&mut self) {
        self.mob.ai.targets = std::mem::take(&mut self.targets);
        self.mob.ai.goals = std::mem::take(&mut self.goals);
    }
}

// LivingEntity.aiStep travelRidden: a player rider still drives a NoAI mount.
fn ridden_without_ai(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause_movement: bool,
) -> ControlFlow<AiPause> {
    if !synced.alive() || !super::equine::controlled(m) {
        return ControlFlow::Continue(());
    }
    super::equine::ridden_step(m, base, synced.read(), w.loop_context);
    m.handle_jumping(base, synced, w);
    let input = Vec3::new(
        f64::from(m.ai.xxa),
        f64::from(m.ai.yya),
        f64::from(m.ai.zza),
    );
    if m.rider.is_some_and(|r| r.client) {
        base.velocity = Vec3::ZERO;
    } else {
        m.travel_until_pause(base, synced, w, level, input, events, pause_movement)
            .map_break(|travel| AiPause::Movement(MovementPhase::Travel(travel)))?;
        hurt_teleports(m, base, synced, w, events);
    }
    ControlFlow::Continue(())
}

/// `Mob.serverAiStep`, which `ai_step` calls for a living mob that isn't immobile. With `pause_movement`, it pauses on goal movement, live breeding birth, or a bee's own hurt (`Break`), and the rest of the step resumes later without coming back through here. A native mod takes the step here through `[[native.mixin]]`, where a Java mod's mixin on `serverAiStep` skips it for a tick (#4678): a cancelling `HEAD` makes it return `Continue(())`, and `ai_step` goes on as after the step.
#[sunrise_mod_api_macros::replaceable]
fn server_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    pause_movement: bool,
) -> ControlFlow<AiPause> {
    // The staged build's head check: when a native row's copy of this function is installed, the copy runs instead of this body. A test installs its copy here.
    #[cfg(test)]
    if let Some(copy) = server_ai_slot::installed() {
        return copy(m, w, level, events, pause_movement);
    }
    // A Java `int`: past `i32::MAX` it wraps, as there.
    m.ai.no_action_time = m.ai.no_action_time.wrapping_add(1);
    // The start of the piglin's, brute's and hoglin's `Brain.tick`: memories that run out, then the sensors, before the goals that stand in for its behaviours.
    if BRAIN_START_MOBS.contains(&m.species()) {
        super::piglin::brain_start(m, base, synced.read(), w, events);
    }
    // The piglin brain's `StartCelebratingIfTargetDead`, before the target goals drop the dead target.
    if m.species() == Species::Piglin {
        super::piglin::celebrate(m, w);
    }
    // A happy ghast set up for its age (ageBoundaryReached runs at once).
    if m.species() == Species::HappyGhast {
        super::happy_ghast::ensure_setup(m, base, synced.read(), Some(w));
    }
    // A saddled mount follows its rider instead of its goals.
    if super::equine::controlled(m) {
        super::equine::ridden_step(m, base, synced.read(), w.loop_context);
        return ControlFlow::Continue(());
    }
    super::riders::drive(m, base, synced.read(), w);
    let tick_count = i64::from(base.tick_count);
    let id_based = tick_count + i64::from(base.id.get());
    let pause_birth = pause_movement && w.asks_live_birth(m.species());
    {
        let BorrowedGoalSelectors {
            mob,
            targets,
            goals,
        } = &mut BorrowedGoalSelectors::new(m);
        let mut cx = Cx {
            base: &mut *base,
            synced: &mut *synced,
            w,
            level,
            events,
        };
        let force = !(id_based % 2 != 0 && tick_count > 1);
        // Native mods can install BreathAir in either selector, not just on dolphins.
        for (selector, phase, breed) in [
            (targets, SelectorPhase::Targets, false),
            (goals, SelectorPhase::Goals, pause_birth),
        ] {
            if pause_movement {
                if let Some(paused) = selector.tick_until_pause(mob, &mut cx, force, breed) {
                    return ControlFlow::Break(goal_pause_to_ai(phase, paused));
                }
            } else if force {
                selector.tick(mob, &mut cx);
            } else {
                selector.tick_running(mob, &mut cx, false);
            }
        }
    }
    finish_server_ai_step_from(
        m,
        base,
        synced,
        w,
        level,
        events,
        None,
        pause_movement,
        pause_birth,
    )
}

fn finish_server_ai_step_from(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    stage: Option<BrainStage>,
    pause_owner: bool,
    pause_birth: bool,
) -> ControlFlow<AiPause> {
    // A creaking looked at stands still: its navigation, move, look and jump controls wait (CreakingPathNavigation and the Creaking*Control).
    let frozen = super::creaking::is_creaking(m) && !super::creaking::can_move(m);
    let animal_brain_active = m.species() == Species::Sniffer
        || m.species() == Species::HappyGhast && m.is_baby()
        || m.species() == Species::CopperGolem
        || m.species() == Species::Axolotl
        || m.species() == Species::Tadpole;
    if stage.is_none() {
        // The bee's navigation waits while it pollinates.
        if !frozen && !super::bee::pollinating(m) {
            m.nav_tick(base, synced.read(), w);
        }
        if pause_owner {
            if super::monster_brain::has_brain(m.species()) {
                super::monster_brain::ensure_brain(m, base);
            }
            if m.species() == Species::Villager {
                super::villager_brain::ensure_brain(m, base, w.game_time, w.day_time);
            }
            if animal_brain_active {
                super::animal_brain::ensure_brain(m, base);
            }
            if m.staged_parts.pending_behaviors.is_some() {
                return ControlFlow::Break(AiPause::RegisterBehaviors(BrainStage::BeforeBrain));
            }
        }
    }
    if !matches!(stage, Some(BrainStage::AfterVillagerBrain)) {
        if super::monster_brain::has_brain(m.species()) {
            // Breeze/Creaking.customServerAiStep: the brain, then updateActivity.
            super::monster_brain::tick(m, base, synced, w, level, events);
        }
        if m.species() == Species::Villager {
            // Villager.customServerAiStep: the brain, then the raid sound roll.
            super::villager::tick_brain(m, base, synced, w, level, events);
            if pause_owner && m.staged_parts.pending_behaviors.is_some() {
                return ControlFlow::Break(AiPause::RegisterBehaviors(
                    BrainStage::AfterVillagerBrain,
                ));
            }
        }
    }
    if m.species() == Species::Villager {
        if let Some(player) = super::villager::ext_mut(m).last_traded_player.take() {
            events.push(MobEvent::VillagerTrade {
                mob: base.id.get(),
                player,
            });
        }
        let _ = m.random.next_int_bound(100);
    }
    // The Warden's and the animals' brains tick here, once per step (#6469, #6470): a staged resume after the villager's brain is a villager's, so it never reaches them twice.
    if m.species() == Species::Warden {
        // Warden.customServerAiStep: the brain and its bookkeeping.
        super::warden::server_ai_step(m, base, synced, w, level, events);
    }
    // Sniffer and HappyGhast.customServerAiStep: the brain (a happy ghast's only while it is a ghastling), then updateActivity.
    if animal_brain_active
        && let Some((event, resume)) =
            super::animal_brain::tick_until_birth(m, base, synced, w, level, events, pause_birth)
    {
        return ControlFlow::Break(AiPause::Breed(event, BreedingPhase::Brain(resume)));
    }
    server_ai_controls(m, base, synced, w, level, events, frozen)
}

fn server_ai_controls(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    frozen: bool,
) -> ControlFlow<AiPause> {
    if m.species() == Species::Bee {
        return bee_server_ai_step(
            m,
            base,
            synced,
            w,
            level,
            events,
            super::bee::ServerAiStage::Start,
        )
        .map_break(AiPause::BeeDamage);
    }
    custom_server_ai_step(
        m,
        &mut Cx {
            base: &mut *base,
            synced: &mut *synced,
            w,
            level,
            events,
        },
    );
    tick_ai_controls(m, base, synced, w, events, frozen);
    ControlFlow::Continue(())
}

/// A bee rejoins `Mob.serverAiStep` at the controls only after its own step is done.
fn bee_server_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    stage: super::bee::ServerAiStage,
) -> ControlFlow<super::bee::ServerAiStage> {
    super::bee::server_ai_step(m, base, synced, w, level, stage)?;
    tick_ai_controls(m, base, synced, w, events, false);
    ControlFlow::Continue(())
}

fn tick_ai_controls(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
    frozen: bool,
) {
    if frozen {
        m.ai.jumping = false;
        return;
    }
    if !super::axolotl::is_playing_dead(m) {
        m.move_control_tick(base, synced, w, events);
        // BeeLookControl: still while angry.
        if !(m.species() == Species::Bee && super::bee::angry(m, w)) {
            m.look_control_tick(base);
        }
    }
    m.jump_control_tick(base, synced.read());
}
/// `Armadillo.pickNextScuteDropTime`: 5 to 10 minutes.
pub(super) fn next_scute_time(m: &mut Mob) -> i32 {
    m.random.next_int_bound(20 * 60 * 5).unwrap_or(0) + 20 * 60 * 5
}
/// `Armadillo.customServerAiStep`: the scute timer keeps counting down and is only reset once `shouldDropLoot` (not a baby, `mob_drops` on) lets it shed.
fn armadillo_server_ai_step(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    mob_drops: bool,
    events: &mut Vec<MobEvent>,
) {
    if !synced.alive() {
        return;
    }
    m.extra.egg_time -= 1;
    if m.extra.egg_time <= 0 && !m.is_baby() && mob_drops {
        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
        events.push(MobEvent::ShedScute {
            mob: base.id.get(),
            at: [base.position().x, base.position().y, base.position().z],
            pitch,
        });
        m.extra.egg_time = next_scute_time(m);
    }
}
fn custom_server_ai_step(m: &mut Mob, cx: &mut Cx) {
    match m.species() {
        Species::Rabbit => {
            let target = m.target_info(cx.w).map(|t| t.position);
            super::rabbit::server_ai_step(m, cx.base, cx.synced, target)
        }
        Species::Cat | Species::Ocelot => super::tame::feline_server_ai_step(m, cx.synced),
        // Armadillo.customServerAiStep: the brain and its activity, then the scute.
        Species::Armadillo => {
            super::armadillo::server_ai_step(m, cx);
            armadillo_server_ai_step(m, cx.base, cx.synced.read(), cx.w.mob_drops, cx.events);
        }
        Species::Sheep => {}
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::ZombieVillager
        | Species::Skeleton
        | Species::Stray
        | Species::Bogged
        | Species::Parched
        | Species::WitherSkeleton
        | Species::ZombifiedPiglin => undead::custom_server_ai_step(m, cx),
        Species::Vindicator => super::illager::vindicator_server_ai_step(m, cx.synced.read()),
        Species::Enderman => super::enderman::custom_server_ai_step(m, cx),
        Species::Blaze => super::nether::blaze_server_ai_step(m, cx),
        Species::ElderGuardian => super::guardian::elder_server_ai_step(m, cx),
        Species::Wither if cx.synced.alive() => {
            super::wither::custom_server_ai_step(m, cx.base, cx.synced, cx.w, cx.events)
        }
        // SpellcasterIllager.customServerAiStep.
        Species::Evoker | Species::Illusioner if m.extra.counter > 0 => m.extra.counter -= 1,
        Species::Bat => super::bat::server_ai_step(m, cx.base, cx.synced.read(), cx.w, cx.events),
        Species::Frog => super::frog::server_ai_step(m, cx.base, cx.w),
        // Hoglin, Piglin and PiglinBrute.customServerAiStep: the brain, then updateActivity, then (AbstractPiglin.customServerAiStep for both piglins) the zombification.
        Species::Piglin | Species::Hoglin => {
            if let Ok(random) = cx.level.random() {
                super::piglin::brain_tick(m, cx.base, cx.synced.read(), cx.w, random, cx.events);
            }
            super::piglin::brain_step(m, cx);
            super::piglin::zombification_tick(m, cx.base, cx.synced, cx.w, cx.events);
        }
        Species::PiglinBrute => {
            if let Ok(random) = cx.level.random() {
                super::piglin::brain_tick(m, cx.base, cx.synced.read(), cx.w, random, cx.events);
            }
            super::piglin::zombification_tick(m, cx.base, cx.synced, cx.w, cx.events);
        }
        Species::Zoglin => super::piglin::zoglin_step(m, cx),
        _ => {}
    }
}
fn species_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> AiStage {
    if family(m.species()) == Family::Aquatic && aquatic::ai_step(m, base, synced, w, level, events)
    {
        return AiStage::DolphinHop;
    }
    match m.species() {
        Species::Enderman => super::enderman::ai_step(m, base, synced.read(), w, events),
        // Endermite.aiStep: `counter` is the life; an endermite not required to persist is discarded at 2400.
        Species::Endermite => super::hostile::endermite_lifetime(m, synced),
        Species::Wolf => super::tame::ai_step(m, base, synced, w, events),
        Species::Cat => super::tame::cat_ai_step(m, base, synced.read(), w, events),
        Species::IronGolem => super::golem::iron_ai_step(m, base, synced.read(), w),
        Species::Piglin | Species::PiglinBrute | Species::Hoglin => super::piglin::ai_step(m),
        Species::Zoglin if m.extra.anim_ticks > 0 => m.extra.anim_ticks -= 1,
        s if super::equine::is_equine(s) => super::equine::ai_step(m, base, synced, w, events),
        Species::Phantom => super::phantom::flap_sound(m, base, events),
        Species::Warden => super::warden::ai_step(m, base, synced.read(), events),
        Species::Guardian | Species::ElderGuardian => {
            super::guardian::ai_step(m, base, synced, w, events)
        }
        Species::Vex => super::vex::ai_step(m, base, synced, w, level),
        Species::Ravager => super::ravager::ai_step(m, base, synced.read(), w, events),
        Species::Wither => {
            if let Ok(random) = level.random() {
                super::wither::ai_step(m, base, synced.read(), w, random, events);
            }
        }
        Species::Allay => super::allay::ai_step(m, base, synced, w, level.damage_tags()),
        Species::Bee => super::bee::ai_step(m, base, w),
        Species::PolarBear => super::polar_bear::ai_step(m, base, synced.read(), w),
        Species::Breeze => super::breeze::ai_step(m, base),
        Species::Sniffer => super::sniffer::ai_step(m, base, synced.read(), events),
        Species::HappyGhast => super::happy_ghast::ai_step(m, base, synced, w),
        Species::Villager => super::villager::ai_step(m, w),
        Species::WanderingTrader => {
            super::villager::ai_step(m, w);
            super::trader::ai_step(m, synced, w);
        }
        Species::Shulker => {
            super::shulker::tick(m, base, synced, w, events);
            if let Ok(random) = level.random() {
                super::shulker::ai_step(m, base, synced, w, random, events);
            }
        }
        Species::SnowGolem => super::golem::snow_ai_step(m, base, w, events),
        Species::CopperGolem => super::copper_golem::ai_step(m, base, w, events),
        Species::Slime | Species::MagmaCube => {
            super::cube::ai_step(m, base, synced.read(), w, events)
        }
        Species::SulfurCube => {
            super::cube::ai_step(m, base, synced.read(), w, events);
            super::sulfur_cube::ai_step(m, base, w, events);
        }
        Species::Nautilus | Species::ZombieNautilus => {
            if let Ok(random) = level.random() {
                super::nautilus::ai_step(m, base, synced.read(), w, random, events);
            }
        }
        Species::Chicken => farm::chicken_ai_step(m, base, synced.read(), w, events),
        Species::Parrot => {
            let passenger = w.rides.vehicle(base.id.get()).is_some();
            super::parrot::calculate_flapping(m, base, passenger);
        }
        Species::Armadillo => super::armadillo::tick(m, base),
        Species::Frog => super::frog::tick(m, base),
        Species::Goat => super::goat::tick(m),
        Species::Fox => super::fox::finish_ai_step(m, base, synced.read(), w, events),
        Species::Turtle => super::turtle::ai_step(m, base, synced.read(), w, events),
        Species::Sheep if m.extra.anim_ticks > 0 => {
            m.extra.anim_ticks -= 1;
        }
        _ => {}
    }
    AiStage::Finish
}

#[cfg(test)]
#[path = "aistep_order_tests.rs"]
mod aistep_order_tests;
#[cfg(test)]
#[path = "hurt_teleport_contact_tests.rs"]
mod hurt_teleport_contact_tests;

#[cfg(test)]
#[path = "ai/tests/age_up_tests.rs"]
mod age_up_tests;
#[cfg(test)]
#[path = "ai/tests/air_tests.rs"]
mod air_tests;
#[cfg(test)]
#[path = "ai/tests/allay_healing_tests.rs"]
mod allay_healing_tests;
#[cfg(test)]
#[path = "ai/tests/attack_sound_tests.rs"]
mod attack_sound_tests;
#[cfg(test)]
#[path = "ai/tests/baby_speed_tests.rs"]
mod baby_speed_tests;
#[cfg(test)]
#[path = "ai/tests/bed_wake_tests.rs"]
mod bed_wake_tests;
#[cfg(test)]
#[path = "ai/tests/breathing_effect_tests.rs"]
mod breathing_effect_tests;
#[cfg(test)]
#[path = "ai/tests/bucket_axolotl_tests.rs"]
mod bucket_axolotl_tests;
#[cfg(test)]
mod burn_and_rose_tests {
    use super::*;
    use std::sync::Arc;
    use sunrise_world::registry::BlockRegistry;

    fn build_with(block: &'static str) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
        move |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            let state = registry.default_state(block).unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -4..4 {
                for z in -4..4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            world.set(0, 64, 0, state).unwrap();
        }
    }

    /// Vanilla 26.3 witness recorded by `tools/test_first_tick_lava_burn_parity.py`: a NoAI pig in lava or dry air on its first and later ticks.
    #[test]
    #[ignore = "run by tools/test_first_tick_lava_burn_parity.py"]
    fn a_mob_loaded_in_lava_burns_on_its_first_tick() {
        let path = std::env::var("SUNRISE_FIRST_TICK_LAVA_BURN_WITNESS").expect(
            "run through tools/test_first_tick_lava_burn_parity.py, which records the witness",
        );
        let witness = std::fs::read_to_string(&path).unwrap_or_else(|err| {
            panic!(
                "missing witness {path} ({err}); run through tools/test_first_tick_lava_burn_parity.py"
            )
        });
        struct Row {
            in_lava: bool,
            initial_fire: i32,
            initial_absorption_bits: u32,
            ticks: usize,
            hurt_time: i32,
            fire: i32,
            health_bits: u32,
            absorption_bits: u32,
        }
        let mut rows = Vec::new();
        for line in witness.lines() {
            if line.is_empty() || line.starts_with('#') || line.starts_with("in_lava\t") {
                continue;
            }
            let mut cols = line.split('\t');
            let in_lava = match cols.next().unwrap() {
                "0" => false,
                "1" => true,
                other => panic!("unexpected in_lava flag {other} in {line}"),
            };
            let initial_fire: i32 = cols.next().unwrap().parse().unwrap();
            let initial_absorption_bits: u32 =
                u32::from_str_radix(cols.next().unwrap(), 16).unwrap();
            let ticks: usize = cols.next().unwrap().parse().unwrap();
            let hurt_time: i32 = cols.next().unwrap().parse().unwrap();
            let fire: i32 = cols.next().unwrap().parse().unwrap();
            let health_bits: u32 = u32::from_str_radix(cols.next().unwrap(), 16).unwrap();
            let absorption_bits: u32 = u32::from_str_radix(cols.next().unwrap(), 16).unwrap();
            assert!(
                cols.next().is_none(),
                "unexpected trailing column in {line}"
            );
            rows.push(Row {
                in_lava,
                initial_fire,
                initial_absorption_bits,
                ticks,
                hurt_time,
                fire,
                health_bits,
                absorption_bits,
            });
        }
        assert!(!rows.is_empty(), "empty 26.3 witness");
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:lava"),
            |w, types| {
                for row in &rows {
                    let kind = Arc::new(types.types["minecraft:pig"].clone());
                    let pos = if row.in_lava {
                        Vec3::new(0.5, 64.0, 0.5)
                    } else {
                        Vec3::new(2.5, 64.0, 2.5)
                    };
                    let mut m = Mob::new(kind, 0.0);
                    let mut base = crate::mobs::living::test_base(&m, 1, pos);
                    let mut synced = MobSyncedWork::for_mob(&m, None);
                    register(&mut m);
                    synced.set_no_ai(true);
                    m.persistent = true;
                    base.fire_ticks = row.initial_fire;
                    m.absorption = f32::from_bits(row.initial_absorption_bits);
                    assert!(m.first_tick);
                    let (mut lr, mut events) = (crate::health::TestLevel::new(0), Vec::new());
                    for _ in 0..row.ticks {
                        events.clear();
                        let old_pos = m.server_old().pos;
                        assert!(tick(
                            &mut MobTurn {
                                mob: &mut m,
                                base: &mut base,
                                synced: &mut synced
                            },
                            old_pos,
                            w,
                            &mut lr.level(),
                            &mut events
                        ));
                    }
                    assert_eq!(
                        m.hurt_time, row.hurt_time,
                        "lava:{} Fire:{} abs:{:08x} ticks:{}",
                        row.in_lava, row.initial_fire, row.initial_absorption_bits, row.ticks
                    );
                    assert_eq!(
                        base.fire_ticks, row.fire,
                        "lava:{} Fire:{} abs:{:08x} ticks:{}",
                        row.in_lava, row.initial_fire, row.initial_absorption_bits, row.ticks
                    );
                    assert_eq!(
                        synced.health().to_bits(),
                        row.health_bits,
                        "lava:{} Fire:{} abs:{:08x} ticks:{}",
                        row.in_lava,
                        row.initial_fire,
                        row.initial_absorption_bits,
                        row.ticks
                    );
                    assert_eq!(
                        m.absorption.to_bits(),
                        row.absorption_bits,
                        "lava:{} Fire:{} abs:{:08x} ticks:{}",
                        row.in_lava,
                        row.initial_fire,
                        row.initial_absorption_bits,
                        row.ticks
                    );
                }
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `LavaCauldronBlock.entityInside`: a pig in a lava cauldron is set alight and takes lava's 4, as a cooking chicken farm needs; one standing on the rim is not inside (#455).
    #[test]
    #[ignore = "daily"]
    fn a_mob_in_a_lava_cauldron_burns() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                build_with("minecraft:lava_cauldron")(world, registry);
                // A second cauldron with powder snow on top of it.
                let cauldron = registry.default_state("minecraft:lava_cauldron").unwrap();
                let snow = registry.default_state("minecraft:powder_snow").unwrap();
                world.set(-3, 64, -3, cauldron).unwrap();
                world.set(-3, 65, -3, snow).unwrap();
            },
            |w, types| {
                for (y, hurt) in [(64.25, true), (65.0, false)] {
                    let kind = Arc::new(types.types["minecraft:pig"].clone());
                    let mut m = Mob::new(kind, 0.0);
                    let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, y, 0.5));
                    let mut synced = MobSyncedWork::for_mob(&m, None);
                    register(&mut m);
                    synced.set_no_ai(true);
                    synced.set_no_gravity(true);
                    let start = synced.health();
                    let (mut lr, mut events) = (crate::health::TestLevel::new(0), Vec::new());
                    let old_pos = m.server_old().pos;
                    assert!(tick(
                        &mut MobTurn {
                            mob: &mut m,
                            base: &mut base,
                            synced: &mut synced
                        },
                        old_pos,
                        w,
                        &mut lr.level(),
                        &mut events
                    ));
                    let expected = if hurt { start - 4.0 } else { start };
                    assert_eq!(synced.health(), expected, "at y {y}");
                    assert_eq!(base.fire_ticks > 0, hurt, "at y {y}");
                }

                let kind = Arc::new(types.types["minecraft:pig"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.96875, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                register(&mut m);
                crate::mobs::finalize::set_baby(&mut m, &mut base, &mut synced, true);
                m.previous = base.position();
                let start = synced.health();
                let (mut lr, mut events) = (crate::health::TestLevel::new(0), Vec::new());
                // A baby fits between the walls: above the fill but within the block bounds is still outside the inside shape.
                effects_from_blocks(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut lr.level(),
                    &mut events,
                );
                assert_eq!(base.fire_ticks, 0);
                assert_eq!(synced.health(), start);

                // Neither box overlaps the cauldron at the ends of the move, but the sweep crosses it and ignites, thaws and hurts once.
                m.previous = Vec3::new(-0.5, 64.5, 0.5);
                crate::mobs::set_base_position(&mut base, Vec3::new(1.5, 64.5, 0.5));
                synced.set_ticks_frozen(100);
                effects_from_blocks(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut lr.level(),
                    &mut events,
                );
                assert_eq!(base.fire_ticks, 300);
                assert_eq!(synced.health(), start - 4.0);
                assert_eq!(synced.ticks_frozen(), 0);

                // The hurt runs after the ignition: a pig the lava kills is already burning when it dies.
                let kind = Arc::new(types.types["minecraft:pig"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.25, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                register(&mut m);
                m.previous = base.position();
                synced.set_health(1.0);
                effects_from_blocks(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut lr.level(),
                    &mut events,
                );
                assert!(!synced.alive());
                assert_eq!(base.fire_ticks, 300);

                // CLEAR_FREEZE thaws a fire-immune mob, which the lava neither lights nor hurts.
                let kind = Arc::new(types.types["minecraft:blaze"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.25, 0.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                register(&mut m);
                m.previous = base.position();
                synced.set_ticks_frozen(100);
                let (start, fire) = (synced.health(), base.fire_ticks);
                effects_from_blocks(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut lr.level(),
                    &mut events,
                );
                assert_eq!(
                    (synced.ticks_frozen(), base.fire_ticks, synced.health()),
                    (0, fire, start)
                );

                // Feet in the lava and back in the powder snow above, in one step: the ignition comes first, so the burning pig melts the snow before EXTINGUISH puts it out.
                let kind = Arc::new(types.types["minecraft:pig"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(-2.5, 64.25, -2.5));
                let mut synced = MobSyncedWork::for_mob(&m, None);
                register(&mut m);
                m.previous = base.position();
                let start = synced.health();
                events.clear();
                effects_from_blocks(
                    &mut m,
                    &mut base,
                    &mut synced,
                    w,
                    &mut lr.level(),
                    &mut events,
                );
                assert_eq!(synced.health(), start - 4.0);
                assert!(!m.is_on_fire(&base));
                assert!(events.iter().any(|event| matches!(
                    event,
                    MobEvent::BreakBlock {
                        pos: [-3, 65, -3],
                        ..
                    }
                )));
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    fn golem(types: &crate::mobs::MobTypes) -> (Mob, EntityBase, MobSyncedWork) {
        let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
        let mut m = Mob::new(kind, 0.0);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let synced = MobSyncedWork::for_mob(&m, None);
        register(&mut m);
        (m, base, synced)
    }

    fn zombie(types: &crate::mobs::MobTypes) -> (Mob, EntityBase, MobSyncedWork) {
        let kind = Arc::new(types.types["minecraft:zombie"].clone());
        let mut m = Mob::new(kind, 0.0);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        register(&mut m);
        synced.set_no_ai(true);
        m.random = sunrise_core::random::LegacyRandom::new(3);
        (m, base, synced)
    }

    /// `Mob.isSunBurnTick`: `isInWaterOrRain() || isInPowderSnow || wasInPowderSnow` is not burnable, so a zombie standing in powder snow only freezes. The draws are the mob's own, so the answer over a run of them is fixed.
    #[test]
    #[ignore = "daily"]
    fn powder_snow_keeps_a_zombie_from_burning_in_daylight() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:powder_snow"),
            |w, types| {
                let mut day = w.clone();
                day.monsters_burn = true;
                let (mut m, mut base, _) = zombie(types);
                let burns =
                    |m: &mut Mob, base: &EntityBase| (0..500).any(|_| sun_burn_tick(m, base, &day));
                assert!(!burns(&mut m, &base), "in the powder snow at (0, 64, 0)");
                // The same mob out of it, in plain daylight: the same draws burn it.
                crate::mobs::set_base_position(&mut base, Vec3::new(3.5, 64.0, 3.5));
                assert!(!m.in_powder_snow);
                assert!(burns(&mut m, &base), "in plain daylight");
                // Having been in the powder snow last tick (`wasInPowderSnow`).
                m.was_in_powder_snow = true;
                assert!(!burns(&mut m, &base), "was in the powder snow");
                // It waits that one tick before the sun reaches it.
                m.was_in_powder_snow = false;
                assert!(burns(&mut m, &base), "the tick after it stepped out");
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `PowderSnowBlock.entityInside`: a mob that is already burning destroys the powder snow (`mobGriefing`) and is put out, once, and then no longer catches fire there in daylight.
    #[test]
    #[ignore = "daily"]
    fn a_burning_zombie_in_powder_snow_breaks_the_block_and_is_put_out() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:powder_snow"),
            |w, types| {
                let mut day = w.clone();
                day.monsters_burn = true;
                let (mut m, mut base, mut synced) = zombie(types);
                m.ignite_for_ticks(&mut base, &mut synced, 100);
                assert!(m.is_on_fire(&base));
                let (mut lr, mut events) = (crate::health::TestLevel::new(7), Vec::new());
                let old_pos = m.server_old().pos;
                assert!(tick(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced
                    },
                    old_pos,
                    &day,
                    &mut lr.level(),
                    &mut events
                ));
                let broken: Vec<([i32; 3], bool)> = events
                    .iter()
                    .filter_map(|e| match e {
                        MobEvent::BreakBlock { pos, drop, .. } => Some((*pos, *drop)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(broken, vec![([0, 64, 0], false)], "the powder snow breaks");
                assert_eq!(base.fire_ticks, 0, "and puts the zombie out");
                events.clear();
                for _ in 0..200 {
                    let old_pos = m.server_old().pos;
                    tick(
                        &mut MobTurn {
                            mob: &mut m,
                            base: &mut base,
                            synced: &mut synced,
                        },
                        old_pos,
                        &day,
                        &mut lr.level(),
                        &mut events,
                    );
                }
                assert!(
                    !base.is_removed() && synced.pending_removal().is_none(),
                    "the zombie stays"
                );
                assert_eq!(base.fire_ticks, 0, "no sun burn while it stands in it");
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, MobEvent::BreakBlock { .. })),
                    "nothing left to destroy"
                );
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `WitherRoseBlock.entityInside` tests the world difficulty and `isInvulnerableTo(wither)`, not the regional difficulty of a fresh chunk and not the hit timer: a golem that was just hurt still gets it.
    #[test]
    #[ignore = "daily"]
    fn wither_rose_applies_wither_whatever_the_hit_timer_and_local_difficulty() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:wither_rose"),
            |w, types| {
                let (mut m, base, mut synced) = golem(types);
                m.invulnerable = 15;
                assert_eq!(w.difficulty.base, 2);
                flower_contact_effects(&mut m, &base, &mut synced, w);
                assert!(m.has_effect("minecraft:wither"), "normal difficulty");

                let mut peaceful = w.clone();
                peaceful.difficulty = crate::mobs::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
                let (mut m, base, mut synced) = golem(types);
                flower_contact_effects(&mut m, &base, &mut synced, &peaceful);
                assert!(!m.has_effect("minecraft:wither"), "peaceful");
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `Entity.checkInsideBlocks` runs `WitherRoseBlock.entityInside` for every block the box sweeps between the tick's start and end: a zombie falling three blocks in one tick (about terminal speed) passes through the rose's cell between the two boxes and gets wither, while one standing beside it does not.
    #[test]
    #[ignore = "daily"]
    fn a_mob_falling_past_a_wither_rose_gets_wither_and_one_beside_it_does_not() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:wither_rose"),
            |w, types| {
                // Boxes 65..67 and 62..64: the rose's cell 64 is between them.
                let (mut falling, mut falling_base, mut falling_synced) = zombie(types);
                falling.previous = Vec3::new(0.5, 65.0, 0.5);
                crate::mobs::set_base_position(&mut falling_base, Vec3::new(0.5, 62.0, 0.5));
                flower_contact_effects(&mut falling, &falling_base, &mut falling_synced, w);
                assert!(
                    falling.has_effect("minecraft:wither"),
                    "inside the rose on the way past it"
                );

                let (mut beside, mut beside_base, mut beside_synced) = zombie(types);
                beside.previous = Vec3::new(3.5, 64.0, 0.5);
                crate::mobs::set_base_position(&mut beside_base, Vec3::new(3.5, 64.0, 0.5));
                flower_contact_effects(&mut beside, &beside_base, &mut beside_synced, w);
                assert!(!beside.has_effect("minecraft:wither"), "beside it");
            },
        );
        assert!(ran, "vanilla data is missing");
    }

    /// `applyEffectsFromBlocks` runs after `baseTick` counted the fire and the invulnerable time down: standing in lava a golem reads Fire 300 (not 299) after its first tick, and the hit that tick starts has its full invulnerable time.
    #[test]
    #[ignore = "daily"]
    fn lava_ignites_to_the_full_time_and_hits_after_the_timers_count_down() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_with("minecraft:lava"),
            |w, types| {
                let (mut m, mut base, mut synced) = golem(types);
                synced.set_no_ai(true);
                synced.set_no_gravity(true);
                let mut events = Vec::new();
                let start = synced.health();
                let old_pos = m.server_old().pos;
                assert!(tick(
                    &mut MobTurn {
                        mob: &mut m,
                        base: &mut base,
                        synced: &mut synced
                    },
                    old_pos,
                    w,
                    level,
                    &mut events
                ));
                assert_eq!(synced.health(), start - 4.0, "one lava hit");
                assert_eq!(base.fire_ticks, 300, "fire after the first tick");
                assert_eq!(m.invulnerable, 20, "the hit's own invulnerable time");
                for _ in 0..10 {
                    let old_pos = m.server_old().pos;
                    assert!(tick(
                        &mut MobTurn {
                            mob: &mut m,
                            base: &mut base,
                            synced: &mut synced
                        },
                        old_pos,
                        w,
                        level,
                        &mut events
                    ));
                }
                assert_eq!(synced.health(), start - 8.0, "second hit on tick 11");
                assert_eq!(base.fire_ticks, 300);
            },
        );
        assert!(ran, "the vanilla test resources must be available");
    }
}
#[cfg(test)]
#[path = "ai/tests/despawn_tests.rs"]
mod despawn_tests;
#[cfg(test)]
#[path = "ai/tests/dolphin_noai_air_tests.rs"]
mod dolphin_noai_air_tests;
#[cfg(test)]
#[path = "ai/tests/effect_pass_structural_tests.rs"]
mod effect_pass_structural_tests;
#[cfg(test)]
#[path = "ai/tests/endermite_goal_tests.rs"]
mod endermite_goal_tests;
#[cfg(test)]
#[path = "ai/tests/feed_tests.rs"]
mod feed_tests;
#[cfg(test)]
#[path = "ai/tests/flight_effect_fall_tests.rs"]
mod flight_effect_fall_tests;
#[cfg(test)]
#[path = "ai/tests/forgiveness_tests.rs"]
mod forgiveness_tests;
#[cfg(test)]
#[path = "ai/tests/fox_screech_tests.rs"]
mod fox_screech_tests;
#[cfg(test)]
#[path = "ai/tests/freeze_tests.rs"]
mod freeze_tests;
#[cfg(test)]
#[path = "ai/tests/frog_tests.rs"]
mod frog_tests;
#[cfg(test)]
#[path = "ai/tests/happy_ghast_ambient_tests.rs"]
mod happy_ghast_ambient_tests;
#[cfg(test)]
#[path = "ai/tests/hidden_absorption_promotion_tests.rs"]
mod hidden_absorption_promotion_tests;
#[cfg(test)]
#[path = "ai/tests/hidden_speed_causal_tests.rs"]
mod hidden_speed_causal_tests;
#[cfg(test)]
#[path = "ai/tests/hit_effect_tests.rs"]
mod hit_effect_tests;
#[cfg(test)]
#[path = "ai/tests/in_wall_tests.rs"]
mod in_wall_tests;
#[cfg(test)]
#[path = "ai/tests/inside_walk_tests.rs"]
mod inside_walk_tests;
#[cfg(test)]
#[path = "ai/tests/iron_golem_push_tests.rs"]
mod iron_golem_push_tests;
#[cfg(test)]
mod noai_breather_air_tests {
    use super::*;
    use std::sync::Arc;

    fn witness_26_3_rows() -> Vec<String> {
        let raw = std::env::var("SUNRISE_NOAI_BREATHER_AIR_WITNESS").expect(
            "run through tools/test_noai_breather_air_parity.py, which records the 26.3 witness",
        );
        let mut path = std::path::PathBuf::from(&raw);
        if path.is_dir() {
            path.push("noai_breather_air.txt");
        }
        let witness = std::fs::read_to_string(&path).unwrap_or_else(|err| {
            panic!(
                "failed to read {} (run tools/test_noai_breather_air_parity.py to record the 26.3 witness): {err}",
                path.display()
            )
        });
        witness
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    }

    fn check(water: bool, no_ai: bool, initial: i32, expected: [i32; 2]) {
        check_species("minecraft:nautilus", water, no_ai, initial, expected);
    }

    fn check_species(id: &str, water: bool, no_ai: bool, initial: i32, expected: [i32; 2]) {
        let build = |world: &mut crate::world::World,
                     registry: &sunrise_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            if water {
                let state = registry.default_state("minecraft:water").unwrap();
                for x in 0..=4 {
                    for z in 0..=4 {
                        for y in 0..=8 {
                            world.set(x, y, z, state).unwrap();
                        }
                    }
                }
            }
        };
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types[id].clone());
            if id == "minecraft:nautilus" {
                assert!(kind.flags.needs_water);
            }
            assert!(
                w.entity_tag_bit(&kind, crate::items::EntityTypeTags::CAN_BREATHE_UNDER_WATER,)
            );
            let mut mob = Mob::new(kind, 0.0);
            let mut mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::new(2.5, 3.0, 2.5));
            let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
            mob_synced.set_no_ai(no_ai);
            mob_synced.set_no_gravity(true);
            mob.persistent = true;
            mob.attrs.speed = 0.0;
            mob_synced.set_health(10.0);
            mob_synced.set_air(initial);
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            for (index, expected) in expected.into_iter().enumerate() {
                let old_pos = mob.server_old().pos;
                assert!(tick(
                    &mut MobTurn {
                        mob: &mut mob,
                        base: &mut mob_base,
                        synced: &mut mob_synced,
                    },
                    old_pos,
                    w,
                    &mut test_level.level(),
                    &mut events
                ));
                assert_eq!(mob_base.tick_count, (index + 1) as u32);
                assert_eq!(mob.fluids.eye_in_water, water);
                assert_eq!(mob_synced.health(), 10.0);
                assert_eq!(mob_synced.no_ai(), no_ai);
                assert_eq!(
                    mob_synced.air(),
                    expected,
                    "{id} water={water}, NoAI={no_ai}, initial={initial}, tick={}",
                    index + 1
                );
            }
        });
        assert!(ran, "prepared mob data must run the {id} full-tick fixture");
    }

    /// `Nautilus.baseTick`: NoAI skips only handleAirSupply; super.baseTick still refills a breathing mob by four, capped at300.
    #[test]
    #[ignore = "daily"]
    fn noai_nautilus_keeps_superclass_refill_in_both_media() {
        for water in [false, true] {
            check(water, true, 300, [300, 300]);
            check(water, true, 100, [104, 108]);
        }
    }

    /// Vanilla 26.3 (witness recorded by `tools/test_noai_breather_air_parity.py`): `LivingEntity.baseTick` refills only while the air is below the maximum, so a NoAI axolotl or nautilus loaded above it keeps its air across full mob ticks, and one just below tops up to it.
    #[test]
    #[ignore = "run by tools/test_noai_breather_air_parity.py"]
    fn noai_breathers_keep_air_above_their_maximum() {
        let rows = witness_26_3_rows();
        let mut checked = 0usize;
        for (species, max) in [("axolotl", 6000), ("nautilus", 300)] {
            let id = format!("minecraft:{species}");
            for (water, scene) in [(false, "0"), (true, "1")] {
                for initial in [max + 1, 32767, max - 6] {
                    let initial_str = initial.to_string();
                    let row = rows
                        .iter()
                        .find(|line| {
                            let mut cols = line.split_ascii_whitespace();
                            cols.next() == Some(species)
                                && cols.next() == Some(scene)
                                && cols.next() == Some("0")
                                && cols.next() == Some(initial_str.as_str())
                        })
                        .unwrap_or_else(|| {
                            panic!(
                                "missing 26.3 witness row for {species} scene={scene} air={initial}"
                            )
                        });
                    let cols: Vec<&str> = row.split_ascii_whitespace().collect();
                    let expected = [
                        cols[6].parse::<i32>().unwrap(),
                        cols[9].parse::<i32>().unwrap(),
                    ];
                    check_species(&id, water, true, initial, expected);
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 12);
    }

    /// With AI, handleAirSupply still uses the pre-super air on land and writes300 in water. The NoAI exception must not alter that policy.
    #[test]
    #[ignore = "daily"]
    fn normal_nautilus_keeps_its_custom_handler() {
        check(false, false, 300, [299, 298]);
        check(false, false, 100, [99, 98]);
        check(true, false, 300, [300, 300]);
        check(true, false, 100, [300, 300]);
    }

    /// Vanilla 26.3 (`VanillaNoAiBreatherAirOracle`, `tools/test_noai_breather_air_parity.py`): a NoAI axolotl or nautilus loaded with a signed-short `Air`, ticked, saved, reloaded and ticked again, over dry air, water, bubble columns at the eye and feet, the breathing effects and a lethal in-wall hurt.
    #[test]
    #[ignore = "run by tools/test_noai_breather_air_parity.py"]
    fn noai_breathers_match_the_pinned_oracle() {
        use super::super::HashMap;
        use sunrise_core::nbt::Tag;
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let water = |scene: i32| (1..=4).contains(&scene);
        let ran = crate::mobs::world::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |world, registry| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                for scene in 0..6 {
                    let x = 2 * scene;
                    let (eye, feet) = match scene {
                        1 => ("minecraft:water", "minecraft:water"),
                        2 => ("minecraft:bubble_column", "minecraft:bubble_column"),
                        3 => ("minecraft:bubble_column", "minecraft:water"),
                        4 => ("minecraft:water", "minecraft:bubble_column"),
                        5 => ("minecraft:stone", "minecraft:air"),
                        _ => ("minecraft:air", "minecraft:air"),
                    };
                    world
                        .set(x, 65, 2, registry.default_state(eye).unwrap())
                        .unwrap();
                    world
                        .set(x, 64, 2, registry.default_state(feet).unwrap())
                        .unwrap();
                }
            },
            |world, types| {
                let types: HashMap<String, Arc<crate::mobs::MobType>> = types
                    .types
                    .iter()
                    .map(|(id, kind)| (id.clone(), Arc::new(kind.clone())))
                    .collect();
                let saved_air = |tag: &Tag| match tag.get("Air") {
                    Some(Tag::Short(air)) => i32::from(*air),
                    other => panic!("no short Air: {other:?}"),
                };
                let mut rows = Vec::new();
                for (species, max) in [("axolotl", 6000), ("nautilus", 300)] {
                    let id = format!("minecraft:{species}");
                    let probe = Mob::new(types[&id].clone(), 0.0);
                    // The eye in block 65, the feet in block 64.
                    let y = 65.05 - probe.eye_height();
                    for scene in 0..6 {
                        for mask in 0..8 {
                            if scene == 5 && mask != 0 {
                                continue;
                            }
                            for air in [10, max - 6, max - 1, max, max + 1, 32767] {
                                let health = if scene == 5 { ",Health:1f" } else { "" };
                                let snbt = format!(
                                    "{{id:\"{id}\",Pos:[{}.5d,{y:?}d,2.5d],NoAI:1b,Air:{air}s{health}}}",
                                    2 * scene
                                );
                                let tag = sunrise_core::nbt::parse_snbt(&snbt).unwrap().0;
                                let (mut first_base, mut first, mut first_synced) =
                                    crate::entity_nbt::mob_from_nbt(&tag, &types, 1, None).unwrap();
                                for (bit, effect) in [
                                    (1, "minecraft:water_breathing"),
                                    (2, "minecraft:conduit_power"),
                                    (4, "minecraft:breath_of_the_nautilus"),
                                ] {
                                    if mask & bit != 0 {
                                        first.add_effect(&mut first_synced, effect, 100, 0);
                                    }
                                }
                                let loaded = first_synced.air();
                                let tick =
                                    |mob: &mut Mob,
                                     base: &mut EntityBase,
                                     synced: &mut MobSyncedWork| {
                                        base_tick(
                                            mob,
                                            base,
                                            synced,
                                            world,
                                            &mut crate::health::TestLevel::new(0).level(),
                                            &mut Vec::new(),
                                        );
                                        assert_eq!(
                                            mob.fluids.eye_in_water,
                                            water(scene),
                                            "fixture immersion"
                                        );
                                        crate::entity_nbt::mob_to_nbt(
                                            mob,
                                            base,
                                            synced.read(),
                                            None,
                                            None,
                                            |_| None,
                                            &Default::default(),
                                        )
                                    };
                                let saved = tick(&mut first, &mut first_base, &mut first_synced);
                                let ticked = first_synced.air();
                                let (mut second_base, mut second, mut second_synced) =
                                    crate::entity_nbt::mob_from_nbt(&saved, &types, 1, None)
                                        .unwrap();
                                let reloaded = second_synced.air();
                                let again = tick(&mut second, &mut second_base, &mut second_synced);
                                rows.push(format!(
                                    "{species} {scene} {mask} {air} {:016x} {loaded} {ticked} {} {reloaded} {} {:08x}",
                                    y.to_bits(),
                                    saved_air(&saved),
                                    saved_air(&again),
                                    first_synced.health().to_bits()
                                ));
                            }
                        }
                    }
                }
                if let Some(path) = std::env::var_os("SUNRISE_NOAI_BREATHER_AIR_OUTPUT") {
                    std::fs::write(path, rows.join("\n") + "\n").unwrap();
                }
                let expected = witness_26_3_rows();
                assert_eq!(expected.len(), 2 * (5 * 8 + 1) * 6);
                assert_eq!(rows.len(), expected.len());
                for (index, (actual, expected)) in rows.iter().zip(expected.iter()).enumerate() {
                    assert_eq!(
                        actual.as_str(),
                        expected.as_str(),
                        "26.3 NoAI breather air row {index} diverged"
                    );
                }
            },
        );
        assert!(ran, "prepared resources must run the NoAI breather fixture");
    }
}
#[cfg(test)]
mod noai_ridden_tests {
    use super::*;
    use std::sync::Arc;

    const WITNESS_ENV: &str = "SUNRISE_NOAI_RIDDEN_TRAVEL_WITNESS";

    struct WitnessRow<'a> {
        case: &'a str,
        saddled: bool,
        no_ai: bool,
        client_auth: bool,
        init_vx: f64,
        init_vy: f64,
        init_vz: f64,
        forward: f32,
        strafe: f32,
        rider_yaw: f32,
        rider_pitch: f32,
        tick: u32,
        px: u64,
        py: u64,
        pz: u64,
        vx: u64,
        vy: u64,
        vz: u64,
        yaw: u32,
        pitch: u32,
        body_yaw: u32,
        head_yaw: u32,
        on_ground: bool,
    }

    struct ActiveCase<'a> {
        case: &'a str,
        mob: Mob,
        mob_base: EntityBase,
        mob_synced: MobSyncedWork,
        level: crate::health::TestLevel,
        events: Vec<MobEvent>,
        last_tick: u32,
    }

    fn parse_bool(s: &str) -> bool {
        match s {
            "0" => false,
            "1" => true,
            other => panic!("unexpected bool token {other:?}"),
        }
    }

    fn parse_f64_bits(s: &str) -> u64 {
        u64::from_str_radix(s, 16).unwrap_or_else(|e| panic!("bad f64 hex {s:?}: {e}"))
    }

    fn parse_f32_bits(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("bad f32 hex {s:?}: {e}"))
    }

    fn parse_witness(text: &str) -> Vec<WitnessRow<'_>> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let c: Vec<&str> = line.split('\t').collect();
                assert_eq!(c.len(), 23, "unexpected column count: {line}");
                WitnessRow {
                    case: c[0],
                    saddled: parse_bool(c[1]),
                    no_ai: parse_bool(c[2]),
                    client_auth: parse_bool(c[3]),
                    init_vx: f64::from_bits(parse_f64_bits(c[4])),
                    init_vy: f64::from_bits(parse_f64_bits(c[5])),
                    init_vz: f64::from_bits(parse_f64_bits(c[6])),
                    forward: f32::from_bits(parse_f32_bits(c[7])),
                    strafe: f32::from_bits(parse_f32_bits(c[8])),
                    rider_yaw: f32::from_bits(parse_f32_bits(c[9])),
                    rider_pitch: f32::from_bits(parse_f32_bits(c[10])),
                    tick: c[11].parse().unwrap(),
                    px: parse_f64_bits(c[12]),
                    py: parse_f64_bits(c[13]),
                    pz: parse_f64_bits(c[14]),
                    vx: parse_f64_bits(c[15]),
                    vy: parse_f64_bits(c[16]),
                    vz: parse_f64_bits(c[17]),
                    yaw: parse_f32_bits(c[18]),
                    pitch: parse_f32_bits(c[19]),
                    body_yaw: parse_f32_bits(c[20]),
                    head_yaw: parse_f32_bits(c[21]),
                    on_ground: parse_bool(c[22]),
                }
            })
            .collect()
    }

    /// Vanilla 26.3 parity (#3040): a ridden NoAI donkey matches the vanilla 26.3 witness `tools/test_noai_ridden_travel_parity.py` records bit-for-bit.
    #[test]
    #[ignore = "run by tools/test_noai_ridden_travel_parity.py"]
    fn a_ridden_noai_donkey_travels_and_turns_with_its_rider() {
        let witness_path = std::env::var(WITNESS_ENV).unwrap_or_else(|_| {
            panic!(
                "{WITNESS_ENV} is not set; run through tools/test_noai_ridden_travel_parity.py, which records the witness"
            )
        });
        let witness_file = {
            let path = std::path::PathBuf::from(&witness_path);
            if path.is_dir() {
                path.join("noai_ridden_travel.tsv")
            } else {
                path
            }
        };
        let witness = std::fs::read_to_string(&witness_file).unwrap_or_else(|err| {
            panic!(
                "could not read {} (from {WITNESS_ENV}): {err}; run through tools/test_noai_ridden_travel_parity.py",
                witness_file.display()
            )
        });
        let rows = parse_witness(&witness);
        assert!(!rows.is_empty(), "26.3 witness must not be empty");
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in 0..16 {
                    for z in 0..16 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                let kind = Arc::new(types.types["minecraft:donkey"].clone());
                let mut active: Option<ActiveCase<'_>> = None;
                for row in &rows {
                    if active.as_ref().is_none_or(|a| a.case != row.case) {
                        assert_eq!(row.tick, 1, "{}: first tick must be 1", row.case);
                        let mut mob = Mob::new(kind.clone(), 0.0);
                        let mut mob_base =
                            crate::mobs::living::test_base(&mob, 1, Vec3::new(8.5, 64.0, 8.5));
                        let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                        mob_synced.set_no_ai(row.no_ai);
                        mob.persistent = true;
                        mob.extra.tame = true;
                        if row.saddled {
                            mob.set_saddle(Some(crate::items::ItemStack::new(
                                "minecraft:saddle",
                                1,
                            )));
                        }
                        mob_base.velocity = Vec3::new(row.init_vx, row.init_vy, row.init_vz);
                        active = Some(ActiveCase {
                            case: row.case,
                            mob,
                            mob_base,
                            mob_synced,
                            level: crate::health::TestLevel::new(0),
                            events: Vec::new(),
                            last_tick: 0,
                        });
                    }
                    let state = active.as_mut().unwrap();
                    assert_eq!(
                        row.tick,
                        state.last_tick + 1,
                        "{}: contiguous ticks",
                        row.case
                    );
                    state.last_tick = row.tick;
                    state.mob.rider = Some(super::super::equine::Rider {
                        forward: row.forward,
                        strafe: row.strafe,
                        yaw: row.rider_yaw,
                        pitch: row.rider_pitch,
                        client: row.client_auth,
                        ..Default::default()
                    });
                    let old_pos = state.mob.server_old().pos;
                    assert!(tick(
                        &mut MobTurn {
                            mob: &mut state.mob,
                            base: &mut state.mob_base,
                            synced: &mut state.mob_synced,
                        },
                        old_pos,
                        w,
                        &mut state.level.level(),
                        &mut state.events
                    ));
                    let ctx = format!("{} tick {}", row.case, row.tick);
                    let (position, velocity) = (state.mob_base.position(), state.mob_base.velocity);
                    assert_eq!(position.x.to_bits(), row.px, "{ctx}: px");
                    assert_eq!(position.y.to_bits(), row.py, "{ctx}: py");
                    assert_eq!(position.z.to_bits(), row.pz, "{ctx}: pz");
                    assert_eq!(velocity.x.to_bits(), row.vx, "{ctx}: vx");
                    assert_eq!(velocity.y.to_bits(), row.vy, "{ctx}: vy");
                    assert_eq!(velocity.z.to_bits(), row.vz, "{ctx}: vz");
                    assert_eq!(state.mob_base.yaw.to_bits(), row.yaw, "{ctx}: yaw");
                    assert_eq!(state.mob_base.pitch.to_bits(), row.pitch, "{ctx}: pitch");
                    assert_eq!(
                        state.mob.body_yaw.to_bits(),
                        row.body_yaw,
                        "{ctx}: body_yaw"
                    );
                    assert_eq!(
                        state.mob.head_yaw.to_bits(),
                        row.head_yaw,
                        "{ctx}: head_yaw"
                    );
                    assert_eq!(
                        state.mob_base.flags.contains(BaseFlags::ON_GROUND),
                        row.on_ground,
                        "{ctx}: on_ground"
                    );
                }
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}
#[cfg(test)]
#[path = "ai/tests/noai_species_step_tests.rs"]
mod noai_species_step_tests;
#[cfg(test)]
mod oxygen_bonus_tests {
    use super::super::HashMap;
    use super::*;
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;

    #[derive(serde::Deserialize)]
    struct Witness {
        minecraft: String,
        cases: Vec<Case>,
    }

    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        entity: String,
        medium: String,
        effect: Option<String>,
        stored_oxygen_bonus_bits: Option<String>,
        ticks: u32,
        attributes: Vec<AttrRow>,
    }

    #[derive(serde::Deserialize)]
    struct AttrRow {
        id: String,
        base_bits: String,
    }

    fn saved_attributes(case: &Case) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        let medium = case.medium.as_str();
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                let block = match medium {
                    "air" => None,
                    "water" => Some("minecraft:water"),
                    "bubble_column" => Some("minecraft:bubble_column"),
                    other => panic!("unexpected medium {other}"),
                };
                if let Some(name) = block {
                    let state = registry.default_state(name).unwrap();
                    for x in 1..=3 {
                        for z in 1..=3 {
                            for y in 3..=8 {
                                world.set(x, y, z, state).unwrap();
                            }
                        }
                    }
                }
            },
            |w, types| {
                let kind = Arc::new(types.types[case.entity.as_str()].clone());
                let kind_map = HashMap::from([(case.entity.clone(), kind)]);
                let mut entries: Vec<(&str, Tag)> = vec![
                    ("id", Tag::String(case.entity.as_str().into())),
                    (
                        "Pos",
                        Tag::List(vec![
                            Tag::Double(2.5_f64.to_bits()),
                            Tag::Double(3.0_f64.to_bits()),
                            Tag::Double(2.5_f64.to_bits()),
                        ]),
                    ),
                    ("NoAI", Tag::Byte(1)),
                    ("NoGravity", Tag::Byte(1)),
                    ("PersistenceRequired", Tag::Byte(1)),
                ];
                if let Some(effect) = &case.effect {
                    entries.push((
                        "active_effects",
                        Tag::List(vec![Tag::compound([
                            ("id", Tag::String(effect.as_str().into())),
                            ("duration", Tag::Int(100)),
                            ("amplifier", Tag::Byte(0)),
                        ])]),
                    ));
                }
                if let Some(bits) = &case.stored_oxygen_bonus_bits {
                    let raw = u64::from_str_radix(bits, 16).unwrap();
                    entries.push((
                        "attributes",
                        Tag::List(vec![Tag::compound([
                            ("id", Tag::String("minecraft:oxygen_bonus".into())),
                            ("base", Tag::Double(raw)),
                        ])]),
                    ));
                }
                let input = Tag::compound(entries);
                let (mut base, mut m, mut synced) =
                    crate::entity_nbt::mob_from_nbt(&input, &kind_map, 1, None).unwrap();
                let (mut level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
                for _ in 0..case.ticks {
                    let old_pos = m.server_old().pos;
                    assert!(tick(
                        &mut MobTurn {
                            mob: &mut m,
                            base: &mut base,
                            synced: &mut synced
                        },
                        old_pos,
                        w,
                        &mut level.level(),
                        &mut events
                    ));
                }
                if case.ticks > 0 {
                    assert_eq!(m.fluids.eye_in_water, medium != "air", "{}", case.name);
                }
                let tag = crate::entity_nbt::mob_to_nbt(
                    &m,
                    &base,
                    synced.read(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                let Some(Tag::List(list)) = tag.get("attributes") else {
                    panic!("no attributes list for {}", case.name);
                };
                for entry in list {
                    let Some(Tag::String(name)) = entry.get("id") else {
                        panic!("attribute entry missing id for {}", case.name);
                    };
                    let Some(Tag::Double(base_bits)) = entry.get("base") else {
                        panic!("attribute entry missing double base for {}", case.name);
                    };
                    out.push((name.to_string().unwrap(), *base_bits));
                }
            },
        );
        assert!(ran, "vanilla data is missing");
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Saved `attributes` against the vanilla 26.3 witness `tools/test_mob_oxygen_bonus_parity.py` records (#2679).
    #[test]
    #[ignore = "run by tools/test_mob_oxygen_bonus_parity.py"]
    fn a_mob_losing_air_under_water_saves_oxygen_bonus() {
        let path = std::env::var_os("SUNRISE_MOB_OXYGEN_BONUS_WITNESS").unwrap_or_else(|| {
            panic!(
                "SUNRISE_MOB_OXYGEN_BONUS_WITNESS is unset; run tools/test_mob_oxygen_bonus_parity.py, which records the witness"
            )
        });
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| {
            panic!(
                "failed to read SUNRISE_MOB_OXYGEN_BONUS_WITNESS ({}): {err}; run tools/test_mob_oxygen_bonus_parity.py",
                std::path::Path::new(&path).display()
            )
        });
        let witness: Witness = serde_json::from_str(&raw).unwrap();
        assert_eq!(witness.minecraft, "26.3");
        assert!(!witness.cases.is_empty());
        for case in &witness.cases {
            let expected: Vec<(String, u64)> = case
                .attributes
                .iter()
                .map(|row| {
                    (
                        row.id.clone(),
                        u64::from_str_radix(&row.base_bits, 16).unwrap(),
                    )
                })
                .collect();
            assert_eq!(saved_attributes(case), expected, "{}", case.name);
        }
    }
}
#[cfg(test)]
#[path = "ai/tests/poison_effect_tests.rs"]
mod poison_effect_tests;
#[cfg(test)]
#[path = "ai/tests/powder_snow_particle_tests.rs"]
mod powder_snow_particle_tests;
#[cfg(test)]
#[path = "ai/tests/ravager_noai_tests.rs"]
mod ravager_noai_tests;
#[cfg(test)]
#[path = "ai/tests/ridden_tests.rs"]
mod ridden_tests;
#[cfg(test)]
#[path = "ai/tests/same_vehicle_push_tests.rs"]
mod same_vehicle_push_tests;
#[cfg(test)]
#[path = "ai/tests/selector_restore_tests.rs"]
mod selector_restore_tests;
#[cfg(test)]
#[path = "ai/tests/server_ai_brain_tests.rs"]
mod server_ai_brain_tests;
#[cfg(test)]
#[path = "ai/tests/server_ai_slot.rs"]
mod server_ai_slot;
#[cfg(test)]
#[path = "ai/tests/silverfish_walk_target_tests.rs"]
mod silverfish_walk_target_tests;
#[cfg(test)]
#[path = "ai/tests/trader_llama_no_ai_tests.rs"]
mod trader_llama_no_ai_tests;
#[cfg(test)]
#[path = "ai/tests/turtle_ambient_tests.rs"]
mod turtle_ambient_tests;
#[cfg(test)]
#[path = "ai/tests/villager_ambient_tests.rs"]
mod villager_ambient_tests;
#[cfg(test)]
#[path = "ai/tests/walk_target_tests.rs"]
mod walk_target_tests;
#[cfg(test)]
#[path = "ai/tests/warden_push_tests.rs"]
mod warden_push_tests;
#[cfg(test)]
#[path = "ai/tests/wither_block_slowdown_tests.rs"]
mod wither_block_slowdown_tests;

#[cfg(test)]
mod client_old_tests {
    use super::*;
    use std::sync::Arc;

    const AT: Vec3 = Vec3::new(2.5, 3.0, 2.5);

    /// A client prediction (`drive`) animates the walk and turns the body from the pose it carries, and never writes the mob's server mirror.
    #[test]
    #[ignore = "daily"]
    fn a_predicted_tick_reads_its_own_pose_and_leaves_the_server_mirror() {
        let build = |world: &mut crate::world::World,
                     _: &sunrise_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        };
        crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
            let sentinel = OldLiving {
                pos: Vec3::new(9.0, 9.0, 9.0),
                yaw: 33.0,
                pitch: 11.0,
                head_yaw: 22.0,
                body_yaw: 44.0,
            };
            let predict = |behind: f64| {
                let kind = Arc::new(types.types["minecraft:pig"].clone());
                let mut mob = Mob::new(kind, 0.0);
                let mut base = crate::mobs::living::test_base(&mob, 1, AT);
                base.yaw = 90.0;
                let mut synced = MobSyncedWork::for_mob(&mob, None);
                synced.set_no_ai(true);
                synced.set_no_gravity(true);
                mob.persistent = true;
                mob.set_server_old(sentinel);
                let start = OldLiving {
                    pos: Vec3::new(AT.x - behind, AT.y, AT.z),
                    yaw: base.yaw,
                    pitch: base.pitch,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                };
                assert!(drive(
                    &mut MobTurn {
                        mob: &mut mob,
                        base: &mut base,
                        synced: &mut synced,
                    },
                    start.pos,
                    start,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                ));
                mob
            };
            let still = predict(0.0);
            assert_eq!(still.server_old(), sentinel);
            assert_eq!(still.limb_speed, 0.0);
            assert_ne!(still.body_yaw, 90.0);
            let walked = predict(0.05);
            assert_eq!(walked.server_old(), sentinel);
            assert!((walked.limb_speed - 0.08).abs() < 1.0e-6);
            assert_eq!(walked.body_yaw, 90.0);
        });
    }

    const WEB_AT: Vec3 = Vec3::new(2.5, 64.0, 2.5);
    const WEB_FREE: Vec3 = Vec3::new(1.5, 64.0, 2.5);
    const WEB_CELL: Vec3 = Vec3::new(6.5, 64.0, 6.5);
    const WEB_SLOW: Vec3 = Vec3::new(0.25, 0.05_f32 as f64, 0.25);

    fn pose(pos: Vec3, base: &EntityBase) -> OldLiving {
        OldLiving {
            pos,
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: 0.0,
            body_yaw: 0.0,
        }
    }

    /// A NoAI pig at `WEB_AT` in a world with `block` (and `properties`) at `cell`, its server mirror at `server_old_at`.
    fn with_pig(
        block: &'static str,
        properties: &'static [(&'static str, &'static str)],
        cell: [i32; 3],
        server_old_at: Vec3,
        run: impl FnOnce(&MobWorld, &mut Mob, &mut EntityBase, &mut MobSyncedWork),
    ) {
        let build = move |world: &mut crate::world::World,
                          registry: &sunrise_world::registry::BlockRegistry| {
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            let state = registry
                .resolve(&sunrise_world::chunk::BlockState {
                    name: block.to_owned(),
                    properties: properties
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                })
                .unwrap();
            world.set(cell[0], cell[1], cell[2], state).unwrap();
        };
        crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
            let kind = Arc::new(types.types["minecraft:pig"].clone());
            let mut mob = Mob::new(kind, 0.0);
            let mut base = crate::mobs::living::test_base(&mob, 1, WEB_AT);
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            synced.set_no_ai(true);
            synced.set_no_gravity(true);
            mob.persistent = true;
            mob.stuck_multiplier = Vec3::ZERO;
            mob.set_server_old(pose(server_old_at, &base));
            run(w, &mut mob, &mut base, &mut synced);
        });
    }

    /// One predicted tick over a cobweb at `WEB_CELL`: the pig's stuck multiplier after it, given the moves it recorded and the pose the tick began at.
    fn predicted_stuck(server_old_at: Vec3, start_at: Vec3, recorded: &[(Vec3, Vec3)]) -> Vec3 {
        let mut stuck = None;
        with_pig(
            "minecraft:cobweb",
            &[],
            [6, 64, 6],
            server_old_at,
            |w, mob, base, synced| {
                for &(from, to) in recorded {
                    mob.moves.add(sunrise_world::entity_move::MovementRecord {
                        from,
                        to,
                        original: None,
                    });
                }
                let start = pose(start_at, base);
                assert!(drive(
                    &mut MobTurn { mob, base, synced },
                    start.pos,
                    start,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                ));
                stuck = Some(mob.stuck_multiplier);
            },
        );
        stuck.unwrap()
    }

    /// A stale server mirror inside a cobweb does not slow a prediction whose own move never crossed it.
    #[test]
    #[ignore = "daily"]
    fn a_predicted_move_ignores_a_cobweb_only_the_server_mirror_was_in() {
        assert_eq!(predicted_stuck(WEB_CELL, WEB_FREE, &[]), Vec3::ZERO);
    }

    /// With no move recorded, the sweep runs from the pose the prediction began at.
    #[test]
    #[ignore = "daily"]
    fn a_predicted_move_through_a_cobweb_is_slowed() {
        assert_eq!(predicted_stuck(WEB_AT, WEB_CELL, &[]), WEB_SLOW);
    }

    /// `Entity.checkInsideBlocks` sweeps the recorded moves, not the old pose: a correction that carried the mount out of a cobweb leaves its move starting beyond it.
    #[test]
    #[ignore = "daily"]
    fn a_correction_across_a_cobweb_does_not_slow_a_move_that_starts_beyond_it() {
        let moves = [(WEB_FREE, WEB_AT)];
        assert_eq!(predicted_stuck(WEB_AT, WEB_CELL, &moves), Vec3::ZERO);
        assert_eq!(
            predicted_stuck(WEB_AT, WEB_CELL, &[(WEB_CELL, WEB_AT)]),
            WEB_SLOW
        );
    }

    /// The first walk of a mob that held a cobweb-crossing move at `WEB_CELL`, after `arrive` ran on it.
    fn first_walk_stuck(arrive: impl FnOnce(&mut Mob, &mut EntityBase)) -> Vec3 {
        let mut stuck = None;
        with_pig(
            "minecraft:cobweb",
            &[],
            [6, 64, 6],
            WEB_AT,
            |w, mob, base, synced| {
                mob.moves.add(sunrise_world::entity_move::MovementRecord {
                    from: WEB_CELL,
                    to: WEB_AT,
                    original: None,
                });
                arrive(mob, base);
                block_walk::effects_from_blocks_since(
                    mob,
                    base,
                    synced,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                    None,
                );
                stuck = Some(mob.stuck_multiplier);
            },
        );
        stuck.unwrap()
    }

    /// A move queued before a dimension change is the old entity's: the new one starts with none.
    #[test]
    #[ignore = "daily"]
    fn the_first_walk_after_a_dimension_change_sweeps_no_queued_move() {
        assert_eq!(first_walk_stuck(|_, _| {}), WEB_SLOW);
        assert_eq!(
            first_walk_stuck(|mob, _| crate::mobs::living::teleports::forget_moves(mob)),
            Vec3::ZERO
        );
    }

    /// `Entity.teleportSetPosition` clears `movementThisTick`: a teleport leaves no queued move to sweep.
    #[test]
    #[ignore = "daily"]
    fn the_first_walk_after_a_teleport_sweeps_no_queued_move() {
        let teleported = first_walk_stuck(|mob, base| {
            crate::mobs::living::teleports::teleport_set_position(mob, base, WEB_AT);
        });
        assert_eq!(teleported, Vec3::ZERO);
    }

    /// `SweetBerryBushBlock.entityInside` pricks a mob that moved this tick, judged from the pose the walk began at, not the server mirror.
    #[test]
    #[ignore = "daily"]
    fn a_bush_prick_is_decided_from_the_pose_the_walk_began_at() {
        let health_after = |server_old_at: Vec3, start_at: Vec3| {
            let mut health = 0.0;
            with_pig(
                "minecraft:sweet_berry_bush",
                &[("age", "3")],
                [2, 64, 2],
                server_old_at,
                |w, mob, base, synced| {
                    let start = Some(pose(start_at, base));
                    block_walk::effects_from_blocks_since(
                        mob,
                        base,
                        synced,
                        w,
                        &mut crate::health::TestLevel::new(0).level(),
                        &mut Vec::new(),
                        start,
                    );
                    health = synced.read().health();
                },
            );
            health
        };
        assert_eq!(health_after(WEB_AT, WEB_FREE), 9.0, "it moved: pricked");
        assert_eq!(
            health_after(WEB_FREE, WEB_AT),
            10.0,
            "it stood: not pricked"
        );
    }
}
