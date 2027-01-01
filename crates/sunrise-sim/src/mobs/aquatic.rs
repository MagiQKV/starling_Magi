//! Water mobs: squid and glow squid (tentacle propulsion), cod, salmon,
//! tropical fish and pufferfish (`AbstractFish`, puffing), and dolphins
//! (breathing, smooth swimming).
use super::{
    Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, Species,
    anim::{Poses, State},
    control::MoveKind,
    goals::{
        Avoid, AvoidEntity, BreathAir, Cx, Goal, HurtByTarget, LookAtPlayer, MeleeAttack, Panic,
        RandomLookAround, Stroll, TryFindWater, goal_clone, reduced,
    },
    nav::NavKind,
};
use crate::blocks::Fluid;
use crate::health::DamageLevel;
use crate::store::base::{BaseFlags, EntityBase, RemovalReason};
use crate::store::entity_store::{MobSpeciesSlots, SyncBits};
use std::f32::consts::PI;
use std::ops::ControlFlow;
use sunrise_core::geometry::trig::{DEG_TO_RAD, Mth};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_level::particle_options::ParticleType;

// Squid animation slots in AnimState.v.
const TENTACLE_MOVEMENT: usize = 0;
pub const TENTACLE_ANGLE: usize = 1;
const X_BODY_ROT: usize = 2;
const Z_BODY_ROT: usize = 3;
const TENTACLE_SPEED: usize = 4;
const ROTATE_SPEED: usize = 5;

/// `Squid.spawnInk`: the squirt sound and 30 ink particles shot from under
/// the squid, turned by its body rotation.
pub(crate) fn spawn_ink(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>) {
    let sound = if m.species() == Species::GlowSquid {
        "entity.glow_squid.squirt"
    } else {
        "entity.squid.squirt"
    };
    let kind = if m.species() == Species::GlowSquid {
        "glow_squid_ink"
    } else {
        "squid_ink"
    };
    // makeSound draws the voice pitch even for a silent squid.
    let pitch = m.voice_pitch();
    if !synced.silent() {
        let at = [base.position().x, base.position().y, base.position().z];
        m.outbox.push(MobEvent::Sound(
            sound,
            at,
            super::ai::sound_volume(m),
            pitch,
        ));
    }
    // rotateVector: xRot(xBodyRotO), then yRot(-yBodyRotO).
    let to_radians = (std::f64::consts::PI / 180.0) as f32;
    let (x_rot, y_rot) = (
        m.anim.vo[X_BODY_ROT] * to_radians,
        -m.server_old().body_yaw * to_radians,
    );
    let rotate = |v: Vec3| v.rotate_x(x_rot).rotate_y(y_rot);
    let pos = rotate(Vec3::new(0.0, -1.0, 0.0)).add_vector(base.position());
    let offset_scale: f32 = if m.is_baby() { 0.1 } else { 0.3 };
    for _ in 0..30 {
        let x = f64::from(m.random.next_float()) * 0.6 - 0.3;
        let z = f64::from(m.random.next_float()) * 0.6 - 0.3;
        let dir = rotate(Vec3::new(x, -1.0, z));
        let d = dir.scale(f64::from(offset_scale + m.random.next_float() * 2.0));
        // ServerLevel.sendParticles with a count of 0 and speed 0.1: one
        // particle moving at the float offset times the float speed, sent to
        // the players within 32 blocks.
        m.outbox.push(MobEvent::LevelParticles {
            kind,
            at: [pos.x, pos.y + 0.5, pos.z],
            spread: [
                f64::from(d.x as f32),
                f64::from(d.y as f32),
                f64::from(d.z as f32),
            ],
            speed: f64::from(0.1f32),
            count: 0,
        });
    }
}
pub(crate) fn init_brain(m: &mut Mob, base: &EntityBase) {
    if matches!(m.species(), Species::Axolotl | Species::Tadpole) {
        super::animal_brain::init(m, i64::from(base.id.get()));
    }
}
pub fn register(m: &mut Mob) {
    use Species as S;
    // WaterAnimal and AgeableWaterCreature: water costs nothing, so swim
    // targets in water pass DefaultRandomPos's malus check.
    if matches!(
        m.species(),
        S::Cod
            | S::Salmon
            | S::TropicalFish
            | S::Pufferfish
            | S::Tadpole
            | S::Squid
            | S::GlowSquid
            | S::Dolphin
    ) {
        m.set_malus(super::path::PathType::Water, 0.0);
    }
    match m.species() {
        S::Squid | S::GlowSquid => {
            m.ai.goals.add(0, SquidRandomMovement);
            m.ai.goals.add(1, SquidFlee { ticks: 0 });
            m.ai.mov.kind = MoveKind::Custom;
            m.ai.nav.kind = NavKind::Water { breach: false };
            let speed = 1.0 / (m.random.next_float() + 1.0) * 0.2;
            m.anim.v[TENTACLE_SPEED] = speed;
        }
        S::Axolotl => {
            // Native controller scaling is essential: the base speed attribute is 1.0.
            m.ai.mov.kind = MoveKind::SmoothSwimming {
                max_turn_x: 85.0,
                max_turn_y: 10.0,
                in_water: 0.1,
                outside: 0.5,
                gravity: false,
            };
            m.ai.look.kind = super::control::LookKind::SmoothSwimming(20.0);
            m.ai.nav.kind = NavKind::Amphibious {
                prefers_shallow: false,
            };
            // `Axolotl()`: water costs nothing, so swim targets in water pass
            // DefaultRandomPos's malus check.
            m.set_malus(super::path::PathType::Water, 0.0);
        }
        S::Tadpole => {
            // `Tadpole()`: `SmoothSwimmingMoveControl(this, 85, 10, 0.02, 0.1, true)`,
            // `SmoothSwimmingLookControl(this, 10)` and a water-bound navigation.
            m.ai.mov.kind = MoveKind::SmoothSwimming {
                max_turn_x: 85.0,
                max_turn_y: 10.0,
                in_water: 0.02,
                outside: 0.1,
                gravity: true,
            };
            m.ai.look.kind = super::control::LookKind::SmoothSwimming(10.0);
            m.ai.nav.kind = NavKind::Water { breach: false };
            // A tadpole is an `AbstractFish`: its goals (panic 1.25, avoid the player, the fish
            // swim goal) run beside `TadpoleAi`'s brain (panic 2.0, looking at players, frog
            // food, swimming about).
            let g = &mut m.ai.goals;
            g.add(0, Panic::new(1.25));
            g.add(2, AvoidEntity::new(Avoid::Player, 8.0, 1.6, 1.4));
            g.add(4, FishSwim(Stroll::swimming(1.0, 40)));
        }
        S::Cod | S::Salmon | S::TropicalFish | S::Pufferfish => {
            let puffer = m.species() == S::Pufferfish;
            let g = &mut m.ai.goals;
            g.add(0, Panic::new(1.25));
            g.add(2, AvoidEntity::new(Avoid::Player, 8.0, 1.6, 1.4));
            g.add(4, FishSwim(Stroll::swimming(1.0, 40)));
            if puffer {
                g.add(1, PufferfishPuff);
            } else {
                let next_start = FollowFlockLeader::next_start_tick(m);
                m.ai.goals.add(5, FollowFlockLeader::new(next_start));
            }
            m.ai.mov.kind = MoveKind::Custom;
            m.ai.nav.kind = NavKind::Water { breach: false };
        }
        S::Dolphin => {
            // `Dolphin`'s `moistness` field starts full.
            m.extra.counter = 2400;
            let g = &mut m.ai.goals;
            g.add(0, BreathAir::default());
            g.add(0, TryFindWater::default());
            g.add(1, super::dolphin::SwimToTreasure::default());
            g.add(2, super::dolphin::SwimWithPlayer::new(4.0));
            g.add(4, Stroll::swimming(1.0, 10));
            g.add(4, RandomLookAround::default());
            g.add(5, LookAtPlayer::new(6.0));
            g.add(5, super::dolphin::Jump::new(10));
            g.add(6, MeleeAttack::new(f64::from(1.2_f32), true));
            g.add(7, super::dolphin::MoveToItem::default());
            g.add(8, super::dolphin::PlayWithItems);
            g.add(8, super::dolphin::FollowPlayerRidden::new(false));
            g.add(8, super::dolphin::FollowPlayerRidden::new(true));
            // `Dolphin.registerGoals`: AvoidEntityGoal(Guardian.class, 8, 1, 1).
            g.add(
                9,
                AvoidEntity::new(
                    Avoid::Species(vec![S::Guardian, S::ElderGuardian]),
                    8.0,
                    1.0,
                    1.0,
                ),
            );
            // `HurtByTargetGoal(this, Guardian.class)`: guardians' hits are ignored.
            m.ai.targets.add(
                1,
                HurtByTarget::new()
                    .alert()
                    .ignoring(&[S::Guardian, S::ElderGuardian]),
            );
            m.ai.mov.kind = MoveKind::SmoothSwimming {
                max_turn_x: 85.0,
                max_turn_y: 10.0,
                in_water: 0.02,
                outside: 0.1,
                gravity: true,
            };
            m.ai.look.kind = super::control::LookKind::SmoothSwimming(10.0);
            m.ai.nav.kind = NavKind::Water { breach: true };
        }
        _ => {}
    }
}
/// Pre-tick updates (Pufferfish.tick puff state).
pub fn tick(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, events: &mut Vec<MobEvent>) {
    if m.species() != Species::Pufferfish || !synced.alive() {
        return;
    }
    let puff = m.extra.size;
    if m.extra.counter > 0 {
        if puff == 0 {
            m.voice(base, synced, "entity.puffer_fish.blow_up", events);
            m.extra.size = 1;
        } else if m.extra.counter > 40 && puff == 1 {
            m.voice(base, synced, "entity.puffer_fish.blow_up", events);
            m.extra.size = 2;
        }
        m.extra.counter += 1;
    } else if puff != 0 {
        if m.extra.counter2 > 60 && puff == 2 {
            m.voice(base, synced, "entity.puffer_fish.blow_out", events);
            m.extra.size = 1;
        } else if m.extra.counter2 > 100 && puff == 1 {
            m.voice(base, synced, "entity.puffer_fish.blow_out", events);
            m.extra.size = 0;
        }
        m.extra.counter2 += 1;
    }
}
/// Pufferfish.getScale by puff state (the dimensions scale with it).
/// `Salmon.Variant.boundingBoxScale`: SMALL 0.5, MEDIUM 1.0, LARGE 1.5.
pub(crate) fn salmon_scale(variant: u8) -> f32 {
    match variant {
        0 => 0.5,
        2 => 1.5,
        _ => 1.0,
    }
}
pub(crate) fn puff_scale(state: i32) -> f64 {
    match state {
        0 => 0.5,
        1 => 0.7,
        _ => 1.0,
    }
}
/// `Bucketable.fromBucket` of a fish or an axolotl; a tadpole's is always true
/// (`Tadpole.setFromBucket` does nothing).
pub fn from_bucket(m: &Mob, synced: MobSyncedRef<'_>) -> bool {
    synced
        .species()
        .and_then(MobSpeciesSlots::from_bucket)
        .unwrap_or(false)
        || m.species() == Species::Tadpole
}
/// `Tadpole.setAgeLockedData`: a golden dandelion flips the lock, puts the
/// age back to 0 and starts the particle timer (40 ticks).
pub fn set_age_locked_data(m: &mut Mob, synced: &mut MobSyncedWork) {
    synced.set_age_locked(!synced.age_locked());
    m.extra.age = 0;
    m.extra.age_lock_particle_timer = 40;
}
/// Species aiStep additions when serverAiStep is skipped by NoAI.
pub(super) fn no_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.species() == Species::Pufferfish {
        // Pufferfish.aiStep's mob contacts run even when serverAiStep is skipped.
        sting_touching_mobs(m, base, synced.read(), w, events);
    }
    if matches!(m.species(), Species::Squid | Species::GlowSquid) {
        // Squid.aiStep runs outside serverAiStep: tentacle cycle, rotation
        // and sinking velocity on land update even when NoAI skips server AI.
        squid_ai_step(m, base, synced.read());
    }
    if m.species() == Species::GlowSquid {
        glow_squid_dark_tick(m);
    }
    if m.species() == Species::Tadpole {
        // Tadpole.aiStep ages it outside serverAiStep too.
        grow_up(m, base, synced, events);
        super::ai::make_age_locked_particle(m, base, synced.read(), events);
    }
}
/// `Tadpole.aiStep`: growing up into a frog after 24000 ticks. A negative
/// loaded age counts up too (`setAge(age + 1)` has no sign check).
fn grow_up(m: &mut Mob, base: &EntityBase, synced: &mut MobSyncedWork, events: &mut Vec<MobEvent>) {
    if !synced.age_locked() {
        m.extra.age += 1;
        if m.extra.age >= 24_000 && !base.is_removed() && synced.pending_removal().is_none() {
            synced.mark_removed(RemovalReason::Discarded);
            // Tadpole.ageUp: playSound at its feet, volume 0.15 (not
            // when silent: Entity.playSound).
            if !synced.silent() {
                let at = [base.position().x, base.position().y, base.position().z];
                events.push(MobEvent::Sound("entity.tadpole.grow_up", at, 0.15, 1.0));
            }
            // `ConversionParams.single(this, false, false)`; the game
            // finalizes the frog and keeps it persistent.
            events.push(MobEvent::Convert {
                key: base.key(),
                from: Box::new(m.clone()),
                from_base: Box::new(*base),
                from_synced: Box::new(synced.clone()),
                kind: "minecraft:frog",
                params: super::conversion::Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: false,
                },
                after: super::conversion::After::Finalize,
                // `Tadpole.aiStep` ages it after `super.aiStep()`, so after travel.
                before_travel: false,
            });
        }
    }
}
/// `AbstractFish.aiStep` pre-travel flop for dry, grounded fish and tadpoles.
pub(super) fn abstract_fish_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    events: &mut Vec<MobEvent>,
) {
    let flop = match m.species() {
        Species::Tadpole => "entity.tadpole.flop",
        Species::Cod => "entity.cod.flop",
        Species::Salmon => "entity.salmon.flop",
        Species::TropicalFish => "entity.tropical_fish.flop",
        Species::Pufferfish => "entity.puffer_fish.flop",
        _ => return,
    };
    if base.flags.contains(BaseFlags::IN_WATER)
        || !base.flags.contains(BaseFlags::ON_GROUND)
        || !m.vertical_collision_below
    {
        return;
    }
    let (a, b) = (m.random.next_float(), m.random.next_float());
    base.velocity = Vec3::new(
        base.velocity.x + f64::from((a * 2.0 - 1.0) * 0.05),
        base.velocity.y + f64::from(0.4_f32),
        base.velocity.z + f64::from((b * 2.0 - 1.0) * 0.05),
    );
    let mut ground = m.ground.with_flags(base.flags);
    ground.on_ground = false;
    ground.clear_support();
    m.ground = super::MobGround::store(ground, &mut base.flags);
    synced.request_sync(SyncBits::NEEDS);
    m.voice(base, synced.read(), flop, events);
}

/// Species aiStep additions. True leaves a dry dolphin's hop to the tick tail,
/// so the owner can settle its dry-out hurt first.
pub(super) fn ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) -> bool {
    use Species as S;
    match m.species() {
        S::Squid => squid_ai_step(m, base, synced.read()),
        S::GlowSquid => {
            squid_ai_step(m, base, synced.read());
            glow_squid_ai_step(m, base, events);
        }
        S::Tadpole => {
            // `Tadpole.aiStep` tail after the pre-travel flop.
            grow_up(m, base, synced, events);
            super::ai::make_age_locked_particle(m, base, synced.read(), events);
        }
        // `Pufferfish.aiStep` tail after the pre-travel flop.
        S::Pufferfish => sting_touching_mobs(m, base, synced.read(), w, events),
        S::Dolphin => {
            // Dolphin.tick: moisture out of water, hop on land.
            if base.flags.contains(BaseFlags::IN_WATER) || super::ai::in_rain(m, base, w) {
                m.extra.counter = 2400;
            } else {
                m.extra.counter -= 1;
                if m.extra.counter <= 0 {
                    // `Dolphin.tick` hurts with `damageSources().dryOut()`: the
                    // death message names dehydration, not drowning.
                    m.damage(
                        base,
                        synced,
                        level,
                        1.0,
                        super::Damage::of(super::DamageKind::DryOut),
                    );
                }
                return true;
            }
        }
        _ => {}
    }
    false
}

/// `Dolphin.tick`: after the dry-out hurt, a grounded dolphin hops and turns.
pub(super) fn dolphin_hop(m: &mut Mob, base: &mut EntityBase) {
    if base.flags.contains(BaseFlags::ON_GROUND) {
        let (a, b) = (m.random.next_float(), m.random.next_float());
        base.velocity = Vec3::new(
            base.velocity.x + f64::from((a * 2.0 - 1.0) * 0.2),
            base.velocity.y + 0.5,
            base.velocity.z + f64::from((b * 2.0 - 1.0) * 0.2),
        );
        base.yaw = m.random.next_float() * 360.0;
        base.flags.remove(BaseFlags::ON_GROUND);
    }
}

/// `EntityTypeTags.NOT_SCARY_FOR_PUFFERFISH`: the mobs a pufferfish leaves
/// alone, its own kind and the water mobs it shares a tank with.
pub(crate) fn not_scary_for_pufferfish(s: Species) -> bool {
    const NOT_SCARY_FOR_PUFFERFISH: [Species; 14] = [
        Species::Cod,
        Species::Salmon,
        Species::TropicalFish,
        Species::Pufferfish,
        Species::Squid,
        Species::GlowSquid,
        Species::Dolphin,
        Species::Turtle,
        Species::Guardian,
        Species::ElderGuardian,
        Species::Tadpole,
        Species::Nautilus,
        Species::ZombieNautilus,
        Species::SulfurCube,
    ];
    NOT_SCARY_FOR_PUFFERFISH.contains(&s)
}

/// `Pufferfish.aiStep` after `AbstractFish.aiStep`: a puffed pufferfish stings
/// every mob that touches it, not only the player. The query is `Mob.class`
/// in its own box inflated by 0.3, filtered by `TARGETING_CONDITIONS` (alive
/// and not `#not_scary_for_pufferfish`; invisibility and line of sight are
/// not tested), and each one takes `Pufferfish.touch`: `doTeamsAllowDamage`,
/// then a `mobAttack` hit for `getPuffState() + 1`. The poison and the sting
/// sound follow a hit that landed, which only the game layer knows.
pub(super) fn sting_touching_mobs(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if !synced.alive() || m.extra.size <= 0 {
        return;
    }
    let area = m.bounds(base).inflate(Vec3::new(0.3, 0.3, 0.3));
    let mob_id = base.id.get();
    for o in w.others_near(area) {
        if o.id != mob_id
            && o.alive
            && !not_scary_for_pufferfish(o.species)
            && o.bounds.intersects(area)
        {
            events.push(MobEvent::PufferfishSting {
                mob: mob_id,
                target: o.id,
                target_key: None,
            });
        }
    }
}

/// Squid.aiStep: tentacle cycle, propulsion and body rotation.
pub(crate) fn squid_ai_step(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>) {
    squid_step(m, base, synced, false);
}

/// `Squid.aiStep` on a remote entity, from packet velocity and without goals; it runs before `ai::client_body_control`, as `LivingEntity.tick` turns the head after `aiStep`.
pub fn squid_client_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    if matches!(m.species(), Species::Squid | Species::GlowSquid) {
        m.anim.vo = m.anim.v;
        squid_step(m, base, synced, true);
    }
    if m.species() == Species::GlowSquid {
        glow_squid_ai_step(m, base, events);
    }
}

/// `GlowSquid.getDarkTicksRemaining`: `DATA_DARK_TICKS_REMAINING`, the ticks
/// left of the dimming a hit gave (kept in `extra.counter`).
pub fn dark_ticks(m: &Mob) -> i32 {
    m.extra.counter
}

/// `GlowSquid.setDarkTicks`: a server sends it to its clients as synched data.
pub fn set_dark_ticks(m: &mut Mob, ticks: i32) {
    m.extra.counter = ticks;
}

/// `GlowSquid.hurtServer`: a hit that went through dims the squid for 100
/// ticks (called after `Squid.hurtServer`'s ink).
pub fn hurt_server(m: &mut Mob) {
    set_dark_ticks(m, 100);
}

/// `GlowSquid.aiStep`: its positive dark timer runs after the parent step,
/// including when NoAI skips server AI. This upkeep consumes no random draws.
pub(super) fn glow_squid_dark_tick(m: &mut Mob) {
    let ticks = dark_ticks(m);
    if ticks > 0 {
        set_dark_ticks(m, ticks - 1);
    }
}

/// `GlowSquid.aiStep` after `super.aiStep()`: the dark timer counts down, and
/// a `glow` particle appears at `getRandomX(0.6)`, `getRandomY()`,
/// `getRandomZ(0.6)` (drawn in that order). A window that simulates the world
/// and a client of a server both draw it, so the server's own `ai_step` pushes
/// the event as well (as the nautilus bubbles do).
fn glow_squid_ai_step(m: &mut Mob, base: &EntityBase, events: &mut Vec<MobEvent>) {
    glow_squid_dark_tick(m);
    let (w, h) = (f64::from(m.width()), f64::from(m.height()));
    let r = &mut m.random;
    let x = base.position().x + w * ((2.0 * r.next_double() - 1.0) * 0.6);
    let y = base.position().y + h * r.next_double();
    let z = base.position().z + w * ((2.0 * r.next_double() - 1.0) * 0.6);
    events.push(MobEvent::ParticleAt {
        kind: ParticleType::Glow.name(),
        at: [x, y, z],
        velocity: [0.0; 3],
    });
}

/// `GlowSquidRenderer.getBlockLightLevel`: the block light a glow squid is
/// drawn with, `lit` being what `EntityRenderer.getBlockLightLevel` gives (15
/// when on fire). It glows brighter the fewer dark ticks are left.
pub fn glow_squid_block_light(m: &Mob, lit: u32) -> u32 {
    // Mth.clampedLerp(1.0F - darkTicks / 10.0F, 0.0F, 15.0F).
    let factor = 1.0f32 - dark_ticks(m) as f32 / 10.0;
    let glow = if factor < 0.0 {
        0
    } else if factor > 1.0 {
        15
    } else {
        (factor * 15.0) as u32
    };
    if glow == 15 { 15 } else { glow.max(lit) }
}

/// Squid.handleEntityEvent(19): begin the next server-synchronised tentacle cycle.
pub fn squid_cycle_event(m: &mut Mob) {
    if matches!(m.species(), Species::Squid | Species::GlowSquid) {
        m.anim.v[TENTACLE_MOVEMENT] = 0.0;
    }
}

fn squid_step(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>, client: bool) {
    let v = &mut m.anim.v;
    v[TENTACLE_MOVEMENT] += v[TENTACLE_SPEED];
    if f64::from(v[TENTACLE_MOVEMENT]) > std::f64::consts::TAU {
        if client {
            v[TENTACLE_MOVEMENT] = PI * 2.0;
        } else {
            v[TENTACLE_MOVEMENT] -= PI * 2.0;
            if m.random.next_int_bound(10).unwrap_or(1) == 0 {
                m.anim.v[TENTACLE_SPEED] = 1.0 / (m.random.next_float() + 1.0) * 0.2;
            }
            m.outbox.push(MobEvent::SquidCycle {
                mob: base.id.get(),
                at: [base.position().x, base.position().y, base.position().z],
            });
        }
    }
    let v = &mut m.anim.v;
    if base.flags.contains(BaseFlags::IN_WATER) {
        if v[TENTACLE_MOVEMENT] < PI {
            let scale = v[TENTACLE_MOVEMENT] / PI;
            v[TENTACLE_ANGLE] = (scale * scale * PI).msin() * PI * 0.25;
            if scale > 0.75 {
                if !client {
                    let mv = m.extra.vector;
                    base.velocity = Vec3::new(mv[0], mv[1], mv[2]);
                }
                m.anim.v[ROTATE_SPEED] = 1.0;
            } else {
                m.anim.v[ROTATE_SPEED] *= 0.8;
            }
        } else {
            v[TENTACLE_ANGLE] = 0.0;
            if !client {
                base.velocity = Vec3::new(
                    base.velocity.x * 0.9,
                    base.velocity.y * 0.9,
                    base.velocity.z * 0.9,
                );
            }
            m.anim.v[ROTATE_SPEED] *= 0.99;
        }
        let mv = base.velocity;
        let horizontal = (mv.x * mv.x + mv.z * mv.z).sqrt();
        m.body_yaw += (-(sunrise_core::geometry::trig::atan2(mv.x, mv.z) as f32) * 57.295776
            - m.body_yaw)
            * 0.1;
        base.yaw = m.body_yaw;
        let v = &mut m.anim.v;
        v[Z_BODY_ROT] += PI * v[ROTATE_SPEED] * 1.5;
        v[X_BODY_ROT] += (-(sunrise_core::geometry::trig::atan2(horizontal, mv.y) as f32)
            * 57.295776
            - v[X_BODY_ROT])
            * 0.1;
    } else {
        v[TENTACLE_ANGLE] = v[TENTACLE_MOVEMENT].msin().abs() * PI * 0.25;
        if !client {
            let yd = if let Some(effect) = m
                .extra
                .effects
                .iter()
                .find(|e| e.id == "minecraft:levitation" || e.id == "levitation")
            {
                0.05 * f64::from(effect.amplifier + 1)
            } else {
                base.velocity.y - m.gravity(synced)
            };
            base.velocity = Vec3::new(0.0, yd * f64::from(0.98_f32), 0.0);
        }
        let v = &mut m.anim.v;
        v[X_BODY_ROT] += (-90.0 - v[X_BODY_ROT]) * 0.02;
    }
}
/// Water travel for axolotls, fish and dolphins.
pub(super) fn travel_in_water(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    input: Vec3,
    events: &mut Vec<MobEvent>,
    pause: bool,
) -> ControlFlow<super::living::TravelPause> {
    let speed = match m.species() {
        Species::Axolotl | Species::Dolphin => m.ai.speed,
        _ => 0.01,
    };
    m.move_relative(base, speed, input);
    m.travel_move(
        base,
        synced,
        w,
        level,
        events,
        pause,
        sunrise_world::travel::TravelMode::Water,
        |m, base, _, _, _, _| {
            m.set_velocity(
                base,
                Vec3::new(
                    base.velocity.x * 0.9,
                    base.velocity.y * 0.9,
                    base.velocity.z * 0.9,
                ),
            );
            // Axolotl.travelInWater has no fish sinking or generic water gravity.
            if m.species() != Species::Axolotl && m.ai.target.is_none() {
                // `Vec3.add(0.0, -0.005, 0.0)`: adding 0.0 turns a -0.0 into 0.0.
                m.set_velocity(
                    base,
                    Vec3::new(
                        base.velocity.x + 0.0,
                        base.velocity.y - 0.005,
                        base.velocity.z + 0.0,
                    ),
                );
            }
        },
    )
}
/// `AbstractFish`: the water mobs that move by `FishMoveControl`.
const FISH: [Species; 4] = [
    Species::Cod,
    Species::Salmon,
    Species::TropicalFish,
    Species::Pufferfish,
];
/// `AbstractSchoolingFish`: the fish that gather in schools.
const SCHOOLING_FISH: [Species; 3] = [Species::Cod, Species::Salmon, Species::TropicalFish];
/// The non-fish whose `removeWhenFarAway` a custom name also keeps.
const NAMED_KEPT_OTHERS: [Species; 2] = [Species::Tadpole, Species::Axolotl];
/// FishMoveControl.tick (fish use it instead of the default move control).
pub(crate) fn fish_move_control(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>) {
    if !FISH.contains(&m.species()) {
        return;
    }
    if m.fluids.eye_in_water {
        base.velocity.y += 0.005;
    }
    if m.ai.mov.operation == super::control::Operation::MoveTo && !m.ai.nav.is_done() {
        let target = (m.ai.mov.speed_modifier * m.movement_speed(synced)) as f32;
        let speed = m.ai.speed + (target - m.ai.speed) * 0.125;
        m.set_speed(speed);
        let [wx, wy, wz] = m.ai.mov.wanted;
        let (xd, yd, zd) = (
            wx - base.position().x,
            wy - base.position().y,
            wz - base.position().z,
        );
        if yd != 0.0 {
            let dd = (xd * xd + yd * yd + zd * zd).sqrt();
            base.velocity.y += f64::from(m.ai.speed) * (yd / dd) * 0.1;
        }
        if xd != 0.0 || zd != 0.0 {
            let y_rot = sunrise_core::geometry::trig::atan2_degrees(zd, xd) - 90.0;
            base.yaw = super::control::rotlerp(base.yaw, y_rot, 90.0);
            m.body_yaw = base.yaw;
        }
    } else {
        m.set_speed(0.0);
    }
}
/// Squid.SquidRandomMovementGoal
#[derive(Clone, Debug)]
pub struct SquidRandomMovement;
impl Goal for SquidRandomMovement {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.ai.no_action_time > 100 {
            m.extra.vector = [0.0; 3];
        } else if m
            .random
            .next_int_bound(super::goals::reduced(50))
            .unwrap_or(1)
            == 0
            || !cx.base.flags.contains(BaseFlags::IN_WATER)
            || m.extra.vector == [0.0; 3]
        {
            let angle = m.random.next_float() * PI * 2.0;
            let y = -0.1 + m.random.next_float() * 0.2;
            m.extra.vector = [
                f64::from(angle.mcos() * 0.2),
                f64::from(y),
                f64::from(angle.msin() * 0.2),
            ];
        }
    }
}
/// Squid.SquidFleeGoal (keeps vanilla's discarded normalize()).
#[derive(Clone, Debug)]
pub struct SquidFlee {
    ticks: i32,
}
impl Goal for SquidFlee {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(by) = m.ai.last_hurt_by.and_then(|w| cx.w.target_info(w)) else {
            return false;
        };
        cx.base.flags.contains(BaseFlags::IN_WATER) && m.distance_sqr(cx.base, by.position) < 100.0
    }
    #[inline]
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.ticks = 0;
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.ticks += 1;
        let Some(by) = m.ai.last_hurt_by.and_then(|w| cx.w.target_info(w)) else {
            return;
        };
        let mut f = [
            cx.base.position().x - by.position.x,
            cx.base.position().y - by.position.y,
            cx.base.position().z - by.position.z,
        ];
        let at = [
            (cx.base.position().x + f[0]).floor() as i32,
            (cx.base.position().y + f[1]).floor() as i32,
            (cx.base.position().z + f[2]).floor() as i32,
        ];
        let air = cx.w.facts.is_air(cx.w.world.block(at[0], at[1], at[2]));
        if cx.w.fluid(at[0], at[1], at[2]) == Fluid::Water || air {
            let length = (f[0] * f[0] + f[1] * f[1] + f[2] * f[2]).sqrt();
            if length > 0.0 {
                let mut avoid = 3.0;
                if length > 5.0 {
                    avoid -= (length - 5.0) / 5.0;
                }
                if avoid > 0.0 {
                    f = f.map(|c| c * avoid);
                }
            }
            if air {
                f[1] = 0.0;
            }
            m.extra.vector = [f[0] / 20.0, f[1] / 20.0, f[2] / 20.0];
        }
    }
}
/// `AbstractFish.removeWhenFarAway` and `Axolotl.removeWhenFarAway`: a fish or
/// an axolotl with a custom name is never removed for distance, and one let out
/// of a bucket is persistent before it (`isPersistenceRequired`).
pub(crate) fn named_keeps_it(m: &Mob, synced: MobSyncedRef<'_>) -> bool {
    synced.custom_name().is_some()
        && (FISH.contains(&m.species()) || NAMED_KEPT_OTHERS.contains(&m.species()))
}
/// `AbstractSchoolingFish`: cod, salmon and tropical fish.
fn schooling(s: Species) -> bool {
    SCHOOLING_FISH.contains(&s)
}
/// `getMaxSchoolSize`: `AbstractFish.getMaxSpawnClusterSize` (8), a salmon's
/// own 5.
fn max_school_size(s: Species) -> i32 {
    if s == Species::Salmon { 5 } else { 8 }
}
/// `isFollower`: its leader is alive.
fn follows(w: &MobWorld, leader: Option<u32>) -> bool {
    leader.and_then(|l| w.seen(l)).is_some_and(|s| s.alive)
}
/// `canBeFollowed`: it has followers and room for more.
fn can_be_followed(s: Species, followers: i32) -> bool {
    followers > 0 && followers + 1 < max_school_size(s)
}
/// `startFollowing` on a recruit, applied after the recruiter's tick. A fish
/// another leader took this tick (its snapshot was older) stays with it.
pub(crate) fn start_following(mobs: &mut impl super::MobRows, fish: u32, leader: u32) {
    let Some(fish_key) = mobs.key_of(fish) else {
        return;
    };
    let Some(current) = mobs.row(fish_key).map(|r| r.mob.extra.leader) else {
        return;
    };
    let alive = |id: u32| {
        mobs.key_of(id)
            .and_then(|key| mobs.row(key))
            .is_some_and(|r| r.synced.alive() && !r.is_removed())
    };
    if current.is_some_and(alive) {
        return;
    }
    if let Some(t) = mobs.row_mut(fish_key) {
        t.mob.extra.leader = Some(leader);
    }
    if let Some(leader_key) = mobs.key_of(leader)
        && let Some(t) = mobs.row_mut(leader_key)
    {
        t.mob.extra.followers += 1;
    }
}
/// `AbstractSchoolingFish.tick`: a leader with no fish of its kind within 8
/// forgets its school, checked once in 200 ticks on the level's random.
pub(crate) fn school_tick(
    m: &mut Mob,
    base: &EntityBase,
    w: &MobWorld,
    level_random: &mut impl RandomSource,
) {
    if !schooling(m.species()) || m.extra.followers <= 0 {
        return;
    }
    if level_random.next_int_bound(200).unwrap_or(0) == 1 {
        let area = m.bounds(base).inflate(Vec3::new(8.0, 8.0, 8.0));
        let species = m.species();
        let others = w
            .others_near(area)
            .filter(|s| {
                s.id != base.id.get()
                    && s.species == species
                    && s.alive
                    && s.bounds.intersects(area)
            })
            .count();
        if others == 0 {
            m.extra.followers = 0;
        }
    }
}
/// `AbstractFish.FishSwimGoal`: random swimming, which a schooling fish
/// that follows a leader leaves (`canRandomSwim`).
#[derive(Clone, Debug)]
pub struct FishSwim(Stroll);
impl Goal for FishSwim {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "FishSwimGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if schooling(m.species()) && follows(cx.w, m.extra.leader) {
            return false;
        }
        self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
}
/// `FollowFlockLeaderGoal`: a fish with no school, every ten seconds or so,
/// joins a school nearby that has room, or gathers the fish around it that
/// follow no one into a school of its own; a follower swims after its
/// leader while it is within 11 blocks.
#[derive(Clone, Debug)]
pub struct FollowFlockLeader {
    next_start: i32,
    recalc: i32,
}
impl FollowFlockLeader {
    pub fn new(next_start: i32) -> Self {
        Self {
            next_start,
            recalc: 0,
        }
    }
    /// `nextStartTick`, on the fish's random.
    pub fn next_start_tick(m: &mut Mob) -> i32 {
        reduced(200 + m.random.next_int_bound(200).unwrap_or(0) % 20)
    }
}
impl Goal for FollowFlockLeader {
    goal_clone!();
    #[inline]
    fn set_start_delay(&mut self, ticks: i32) {
        self.next_start = ticks;
    }
    #[inline]
    fn name(&self) -> &'static str {
        "FollowFlockLeaderGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.extra.followers > 0 {
            return false;
        }
        if follows(cx.w, m.extra.leader) {
            return true;
        }
        if self.next_start > 0 {
            self.next_start -= 1;
            return false;
        }
        self.next_start = Self::next_start_tick(m);
        // The fish of its kind around it that lead a school with room or
        // follow no one, in level order; itself as it is now.
        let species = m.species();
        let area = m.bounds(cx.base).inflate(Vec3::new(8.0, 8.0, 8.0));
        let mut near: Vec<&crate::mobs::Seen> =
            cx.w.others_near(area)
                .filter(|s| s.species == species && s.alive && s.bounds.intersects(area))
                .collect();
        // `getEntitiesOfClass`: the sections in signed packed order; in each, as they entered it.
        near.sort_by_key(|s| (s.section.section as i64, s.section.at));
        let candidates: Vec<(u32, Option<u32>, i32)> = near
            .into_iter()
            .map(|s| {
                if s.id == cx.base.id.get() {
                    (s.id, m.extra.leader, m.extra.followers)
                } else {
                    (s.id, s.school.0, s.school.1)
                }
            })
            .filter(|&(_, leader, followers)| {
                can_be_followed(species, followers) || !follows(cx.w, leader)
            })
            .collect();
        let (leader, school_size) = candidates
            .iter()
            .find(|c| can_be_followed(species, c.2))
            .map_or((cx.base.id.get(), m.extra.followers + 1), |c| {
                (c.0, c.2 + 1)
            });
        // addFollowers: the limit counts the leader before it is skipped.
        let room = (max_school_size(species) - school_size).max(0) as usize;
        for &(id, ..) in candidates
            .iter()
            .filter(|c| !follows(cx.w, c.1))
            .take(room)
            .filter(|c| c.0 != leader)
        {
            if id == cx.base.id.get() {
                m.extra.leader = Some(leader);
                cx.events.push(MobEvent::SchoolSize { leader, by: 1 });
            } else {
                cx.events
                    .push(MobEvent::StartFollowing { fish: id, leader });
            }
        }
        follows(cx.w, m.extra.leader)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra
            .leader
            .and_then(|l| cx.w.seen(l))
            .is_some_and(|l| l.alive && m.distance_sqr(cx.base, l.position) <= 121.0)
    }
    #[inline]
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(leader) = m.extra.leader.take() {
            cx.events.push(MobEvent::SchoolSize { leader, by: -1 });
        }
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.recalc -= 1;
        if self.recalc > 0 {
            return;
        }
        self.recalc = reduced(10);
        // pathToLeader
        if let Some(l) = m
            .extra
            .leader
            .and_then(|l| cx.w.seen(l))
            .filter(|l| l.alive)
        {
            let at = [l.position.x, l.position.y, l.position.z];
            m.nav_move_to_entity(cx.base, cx.synced.read(), cx.w, at, 1, 1.0);
        }
    }
}
/// Pufferfish.PufferfishPuffGoal: inflate when a mob or player is within 2.
#[derive(Clone, Debug)]
pub struct PufferfishPuff;
impl Goal for PufferfishPuff {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let area = m.bounds(cx.base).inflate(Vec3::new(2.0, 2.0, 2.0));
        let player = cx
            .w
            .selected_player()
            .is_some_and(|p| p.alive && !p.creative && !p.spectator && area.intersects(p.bounds));
        // TARGETING_CONDITIONS: not #not_scary_for_pufferfish, and alive.
        let mob = cx.w.others_near(area).any(|s| {
            s.id != cx.base.id.get()
                && s.alive
                && !not_scary_for_pufferfish(s.species)
                && area.intersects(s.bounds)
        });
        player || mob
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.counter = 1;
        m.extra.counter2 = 0;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.counter = 0;
    }
}
/// finalizeSpawn variants (tropical fish patterns and colours).
/// TropicalFish.COMMON_VARIANTS: (pattern index, base colour, pattern colour).
pub const COMMON_TROPICAL: [(u8, u8, u8); 22] = [
    (7, 1, 7),
    (6, 7, 7),
    (6, 7, 11),
    (11, 0, 7),
    (1, 11, 7),
    (0, 1, 0),
    (5, 6, 3),
    (9, 10, 4),
    (11, 0, 14),
    (5, 0, 4),
    (8, 0, 7),
    (11, 0, 1),
    (3, 9, 6),
    (4, 5, 3),
    (10, 14, 0),
    (2, 7, 14),
    (9, 14, 0),
    (6, 0, 4),
    (0, 14, 0),
    (1, 7, 0),
    (3, 9, 4),
    (6, 4, 4),
];
pub fn finalize(m: &mut Mob, r: &mut impl RandomSource) {
    if m.species() == Species::TropicalFish {
        let (p, b, c) = if r.next_float() < 0.9 {
            COMMON_TROPICAL[r.next_int_bound(COMMON_TROPICAL.len() as i32).unwrap_or(0) as usize]
        } else {
            (
                r.next_int_bound(12).unwrap_or(0) as u8,
                r.next_int_bound(16).unwrap_or(0) as u8,
                r.next_int_bound(16).unwrap_or(0) as u8,
            )
        };
        m.extra.variant = p;
        m.extra.variant2 = b;
        m.extra.variant3 = c;
    }
}
/// Model animation for the water mobs.
pub fn anim(m: &Mob, base: &EntityBase, s: &State, p: &mut Poses) {
    use Species as S;
    let in_water = base.flags.contains(BaseFlags::IN_WATER);
    let amp = if in_water { 1.0 } else { 1.5 };
    match m.species() {
        S::Squid | S::GlowSquid => {
            let angle = m.anim.lerp(TENTACLE_ANGLE, s.partial);
            for i in 0..8 {
                p.xrot(&format!("tentacle{i}"), angle);
            }
        }
        S::Cod => p.yrot("tail_fin", -amp * 0.45 * (0.6 * s.age).msin()),
        // TadpoleModel: a stronger tail swing out of water.
        S::Tadpole => {
            let a = if in_water { 1.0 } else { 1.5 };
            p.yrot("tail", -a * 0.25 * (0.3 * s.age).msin())
        }
        S::TropicalFish => p.yrot("tail", -amp * 0.45 * (0.6 * s.age).msin()),
        S::Salmon => {
            let (a, k) = if in_water { (1.0, 1.0) } else { (1.3, 1.7) };
            p.yrot("body_back", -a * 0.25 * (k * 0.6 * s.age).msin());
        }
        S::Pufferfish => {
            let fin = 0.2 - 0.4 * (s.age * 0.2).msin();
            if p.has("right_blue_fin") {
                p.zrot("right_blue_fin", -fin);
                p.zrot("left_blue_fin", fin);
            } else {
                p.zrot("right_fin", -fin);
                p.zrot("left_fin", fin);
            }
        }
        S::Dolphin => {
            p.xrot("body", s.x_rot * DEG_TO_RAD);
            p.yrot("body", s.y_rot * DEG_TO_RAD);
            let moving =
                base.velocity.x * base.velocity.x + base.velocity.z * base.velocity.z > 1.0e-7;
            if moving {
                p.get("body")[3] += -0.05 - 0.05 * (s.age * 0.3).mcos();
                p.xrot("tail", -0.1 * (s.age * 0.3).mcos());
                p.xrot("tail_fin", -0.2 * (s.age * 0.3).mcos());
            }
        }
        _ => {}
    }
}
/// Renderer setupRotations for the water mobs (replacing or extending the default).
pub fn rotations(m: &Mob, base: &EntityBase, alpha: f32, body: f32) -> Option<glam::Mat4> {
    use Species as S;
    let age = base.tick_count as f32 + alpha;
    let in_water = base.flags.contains(BaseFlags::IN_WATER);
    match m.species() {
        S::Squid | S::GlowSquid => {
            let baby = m.is_baby();
            let x = m.anim.lerp(X_BODY_ROT, alpha);
            let z = m.anim.lerp(Z_BODY_ROT, alpha);
            Some(
                glam::Mat4::from_translation(glam::Vec3::new(
                    0.0,
                    if baby { 0.25 } else { 0.5 },
                    0.0,
                )) * glam::Mat4::from_rotation_y((180.0 - body) * DEG_TO_RAD)
                    * glam::Mat4::from_rotation_x(x * DEG_TO_RAD)
                    * glam::Mat4::from_rotation_y(z * DEG_TO_RAD)
                    * glam::Mat4::from_translation(glam::Vec3::new(
                        0.0,
                        if baby { -0.6 } else { -1.2 },
                        0.0,
                    )),
            )
        }
        S::Cod | S::Salmon | S::TropicalFish => {
            let (a, k) = if m.species() == S::Salmon && !in_water {
                (1.3, 1.7)
            } else {
                (1.0, 1.0)
            };
            let mut t = glam::Mat4::from_rotation_y((180.0 - body) * DEG_TO_RAD)
                * glam::Mat4::from_rotation_y((a * 4.3 * (k * 0.6 * age).msin()) * DEG_TO_RAD);
            if !in_water {
                let off = if m.species() == S::Cod {
                    glam::Vec3::new(0.1, 0.1, -0.1)
                } else {
                    glam::Vec3::new(0.2, 0.1, 0.0)
                };
                t *= glam::Mat4::from_translation(off) * glam::Mat4::from_rotation_z(PI / 2.0);
            }
            Some(t)
        }
        S::Pufferfish => Some(
            glam::Mat4::from_translation(glam::Vec3::new(0.0, (age * 0.05).mcos() * 0.08, 0.0))
                * glam::Mat4::from_rotation_y((180.0 - body) * DEG_TO_RAD),
        ),
        _ => None,
    }
}
#[cfg(test)]
mod test_rows {
    use super::*;
    use crate::mobs::{LiveMobs, MobRead, MobRows, MobTurn, Seen};
    use crate::store::key::EntityKey;

    pub(super) struct Rows(pub Vec<(EntityKey, Mob, EntityBase, MobSyncedWork)>);

    struct Others<'a>(Vec<MobRead<'a>>);

    impl LiveMobs for Others<'_> {
        fn find(&self, id: u32) -> Option<MobRead<'_>> {
            self.0.iter().copied().find(|r| r.base.id.get() == id)
        }

        fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
            self.0.iter().for_each(|&r| visitor(r));
        }
    }

    impl FromIterator<(Mob, EntityBase, MobSyncedWork)> for Rows {
        fn from_iter<I: IntoIterator<Item = (Mob, EntityBase, MobSyncedWork)>>(rows: I) -> Self {
            Self(
                rows.into_iter()
                    .enumerate()
                    .map(|(slot, (mob, base, synced))| {
                        (EntityKey::from_parts(slot as u32, 0), mob, base, synced)
                    })
                    .collect(),
            )
        }
    }

    impl Rows {
        pub(super) fn mob_at(&self, slot: usize) -> &Mob {
            &self.0[slot].1
        }

        pub(super) fn synced_at(&self, slot: usize) -> &MobSyncedWork {
            &self.0[slot].3
        }

        pub(super) fn at_mut(
            &mut self,
            slot: usize,
        ) -> (&mut Mob, &mut EntityBase, &mut MobSyncedWork) {
            let (_, mob, base, synced) = &mut self.0[slot];
            (mob, base, synced)
        }

        pub(super) fn seen_at(&self, slot: usize) -> Seen {
            let (_, mob, base, synced) = &self.0[slot];
            mob.seen(
                base,
                synced.read(),
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )
        }
    }

    impl MobRows for Rows {
        fn key_of(&self, id: u32) -> Option<EntityKey> {
            self.0
                .iter()
                .find(|(_, _, base, _)| base.id.get() == id)
                .map(|(key, ..)| *key)
        }

        fn row(&self, key: EntityKey) -> Option<MobRead<'_>> {
            self.0
                .iter()
                .find(|(k, ..)| *k == key)
                .map(|(_, mob, base, synced)| MobRead {
                    mob,
                    base,
                    synced: synced.read(),
                })
        }

        fn row_mut(&mut self, key: EntityKey) -> Option<MobTurn<'_>> {
            self.0
                .iter_mut()
                .find(|(k, ..)| *k == key)
                .map(|(_, mob, base, synced)| MobTurn { mob, base, synced })
        }

        fn pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(MobTurn<'_>, MobTurn<'_>)> {
            let slot = |key| self.0.iter().position(|(k, ..)| *k == key);
            let (i, j) = (slot(a)?, slot(b)?);
            let [x, y] = self.0.get_disjoint_mut([i, j]).ok()?;
            Some((
                MobTurn {
                    mob: &mut x.1,
                    base: &mut x.2,
                    synced: &mut x.3,
                },
                MobTurn {
                    mob: &mut y.1,
                    base: &mut y.2,
                    synced: &mut y.3,
                },
            ))
        }

        fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
            self.0.iter().for_each(|(_, mob, base, synced)| {
                visitor(MobRead {
                    mob,
                    base,
                    synced: synced.read(),
                })
            });
        }

        fn with_rest<R>(
            &mut self,
            a: EntityKey,
            b: Option<EntityKey>,
            f: impl FnOnce(&mut MobTurn<'_>, Option<&mut MobTurn<'_>>, &dyn LiveMobs) -> R,
        ) -> Option<R> {
            let (mut first, mut second, mut rest) = (None, None, Vec::new());
            for (key, mob, base, synced) in &mut self.0 {
                if *key == a {
                    first = Some(MobTurn { mob, base, synced });
                } else if b == Some(*key) {
                    second = Some(MobTurn { mob, base, synced });
                } else {
                    rest.push(MobRead {
                        mob: &*mob,
                        base: &*base,
                        synced: synced.read(),
                    });
                }
            }
            let mut first = first?;
            if b.is_some() && second.is_none() {
                return None;
            }
            Some(f(&mut first, second.as_mut(), &Others(rest)))
        }
    }
}

#[cfg(test)]
mod school_tests {
    use super::test_rows::Rows;
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;

    fn cod(id: u32) -> (Mob, EntityBase, MobSyncedWork) {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:cod".into();
        k.species = Species::Cod;
        let m = Mob::new(kind, 0.0);
        let base = crate::mobs::living::test_base(&m, id, Vec3::ZERO);
        let synced = MobSyncedWork::for_mob(&m, None);
        (m, base, synced)
    }
    /// `Salmon.getDefaultDimensions` is `getSalmonScale()` applied to the whole
    /// fish box: small 0.5, medium 1.0, large 1.5.
    #[test]
    fn a_salmon_box_follows_its_variant() {
        let mut k = kind();
        Arc::make_mut(&mut k).species = Species::Salmon;
        let mut m = Mob::new(k, 0.0);
        m.extra.variant = 1;
        let (w, h, e) = m.dims();
        let (bw, bh, be) = (w as f32, h as f32, e as f32);
        m.extra.variant = 0;
        assert_eq!(
            m.dims(),
            (
                f64::from(bw * 0.5),
                f64::from(bh * 0.5),
                f64::from(be * 0.5)
            ),
            "a small salmon is half the medium box"
        );
        m.extra.variant = 2;
        assert_eq!(
            m.dims(),
            (
                f64::from(bw * 1.5),
                f64::from(bh * 1.5),
                f64::from(be * 1.5)
            ),
            "a large salmon is half again"
        );
        // The medium variant is the type's box, unchanged.
        m.extra.variant = 1;
        assert_eq!(m.dims(), (w, h, e));
        // Salmon.Variant.DEFAULT: a salmon finalizeSpawn never sized is medium.
        let mut k = kind();
        Arc::make_mut(&mut k).species = Species::Salmon;
        assert_eq!(Mob::new(k, 0.0).dims(), (w, h, e));
    }
    /// `Squid.spawnInk`: 30 `sendParticles` calls with a count of 0 and a
    /// speed of 0.1, so the server sends them (the clients scale the offset
    /// by the speed). A client-only `ParticleAt` would never leave the server.
    #[test]
    fn a_squid_sends_its_ink_as_server_particles() {
        let mut k = kind();
        let k2 = Arc::make_mut(&mut k);
        k2.id = "minecraft:squid".into();
        k2.species = Species::Squid;
        let mut m = Mob::new(k, 0.0);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 60.0, 0.0));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_silent(true);
        spawn_ink(&mut m, &base, synced.read());
        let ink: Vec<_> = m
            .outbox
            .iter()
            .filter_map(|e| match e {
                MobEvent::LevelParticles {
                    kind: "squid_ink",
                    spread,
                    speed,
                    count: 0,
                    ..
                } => Some((*spread, *speed)),
                _ => None,
            })
            .collect();
        assert_eq!(ink.len(), 30);
        assert!(ink.iter().all(|(_, speed)| *speed == f64::from(0.1f32)));
        // The offset is the unscaled direction: `0.3 + nextFloat * 2` long
        // for an adult, mostly downward, never already multiplied by 0.1.
        assert!(ink.iter().any(|(d, _)| d[1] < -0.3));
        assert!(
            !m.outbox
                .iter()
                .any(|e| matches!(e, MobEvent::ParticleAt { .. }))
        );
    }
    /// `Tadpole.aiStep`: `setAge(age + 1)` whatever the sign, so a tadpole
    /// loaded with `Age:-100` reads `-99` after one tick; an age-locked one
    /// stays put.
    #[test]
    fn a_tadpole_with_a_negative_age_still_ages() {
        let mut k = kind();
        Arc::make_mut(&mut k).species = Species::Tadpole;
        let mut m = Mob::new(k, 0.0);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        let mut synced = MobSyncedWork::for_mob(&m, None);
        m.extra.age = -100;
        let mut events = Vec::new();
        grow_up(&mut m, &base, &mut synced, &mut events);
        assert_eq!(m.extra.age, -99);
        assert!(synced.set_age_locked(true));
        grow_up(&mut m, &base, &mut synced, &mut events);
        assert_eq!(m.extra.age, -99);
        assert!(events.is_empty());
    }
    #[test]
    fn school_sizes() {
        assert_eq!(max_school_size(Species::Cod), 8);
        assert_eq!(max_school_size(Species::TropicalFish), 8);
        assert_eq!(max_school_size(Species::Salmon), 5);
        // canBeFollowed: followers and room (schoolSize below the maximum).
        assert!(!can_be_followed(Species::Cod, 0));
        assert!(can_be_followed(Species::Cod, 6));
        assert!(!can_be_followed(Species::Cod, 7));
        assert!(!can_be_followed(Species::Salmon, 4));
    }
    #[test]
    fn a_recruit_another_leader_took_stays_with_it() {
        let mut mobs: Rows = [cod(1), cod(2), cod(3)].into_iter().collect();
        start_following(&mut mobs, 3, 1);
        assert_eq!(mobs.mob_at(2).extra.leader, Some(1));
        assert_eq!(mobs.mob_at(0).extra.followers, 1);
        start_following(&mut mobs, 3, 2);
        assert_eq!(mobs.mob_at(2).extra.leader, Some(1));
        assert_eq!(mobs.mob_at(1).extra.followers, 0);
        // A dead leader's follower is free again.
        mobs.at_mut(0).2.set_health(0.0);
        start_following(&mut mobs, 3, 2);
        assert_eq!(mobs.mob_at(2).extra.leader, Some(2));
        assert_eq!(mobs.mob_at(1).extra.followers, 1);
    }
    #[test]
    fn schooling_fish_draw_their_start_delay() {
        let (mut m, ..) = cod(1);
        let start = FollowFlockLeader::next_start_tick(&mut m);
        assert!((100..=110).contains(&start));
    }
}

#[cfg(test)]
mod pufferfish_sting_tests {
    use super::test_rows::Rows;
    use super::*;
    use crate::mobs::TeamsView;
    use crate::mobs::apply_brain_events;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn mob_tick_dispatches_puffed_contacts_with_or_without_ai() {
        assert!(
            with_test_world(&[], |w, types| {
                let target = Mob::new(Arc::new(types.types["minecraft:pig"].clone()), 0.0);
                let target_base =
                    crate::mobs::living::test_base(&target, 2, Vec3::new(0.5, 64.0, 0.5));
                let target_synced = MobSyncedWork::for_mob(&target, None);
                let others = [target.seen(
                    &target_base,
                    target_synced.read(),
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                )];
                let world = MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    goal_host: None,
                    others: &others,
                    ..w.clone()
                };
                for no_ai in [true, false] {
                    for puff in [0, 2] {
                        let mut fish =
                            Mob::new(Arc::new(types.types["minecraft:pufferfish"].clone()), 0.0);
                        let mut fish_base =
                            crate::mobs::living::test_base(&fish, 1, Vec3::new(0.5, 64.0, 0.5));
                        let mut fish_synced = MobSyncedWork::for_mob(&fish, None);
                        fish_synced.set_no_ai(no_ai);
                        fish_synced.set_no_gravity(true);
                        fish.persistent = true;
                        fish.extra.size = puff;
                        let mut events = Vec::new();
                        let mut test_level = crate::health::TestLevel::new(0);
                        assert!(fish.tick(
                            &mut fish_base,
                            &mut fish_synced,
                            &world,
                            &mut test_level.level(),
                            &mut events
                        ));
                        let stings: Vec<_> = events
                            .iter()
                            .filter_map(|event| match event {
                                MobEvent::PufferfishSting { target, .. } => Some(*target),
                                _ => None,
                            })
                            .collect();
                        let expected = if puff == 2 { vec![2] } else { Vec::new() };
                        assert_eq!(stings, expected, "NoAI={no_ai}, puff={puff}");
                    }
                }
            }),
            "vanilla data is missing"
        );
    }

    /// What a pufferfish puffed to `puff` stings in one `ai_step`, as
    /// `(target, damage)`, with `others` standing `x` blocks east of it.
    fn stings(
        level: &mut DamageLevel<'_>,
        puff: i32,
        others: &[(&str, f64)],
    ) -> Option<Vec<(u32, f32)>> {
        let mut built = None;
        with_test_world(&[], |_, types| {
            let mob = |id: u32, name: &str, at: Vec3| {
                let mob = Mob::new(Arc::new(types.types[name].clone()), 0.0);
                let base = crate::mobs::living::test_base(&mob, id, at);
                let synced = MobSyncedWork::for_mob(&mob, None);
                (mob, base, synced)
            };
            let mut fish = mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
            fish.0.extra.size = puff;
            let targets: Vec<_> = others
                .iter()
                .enumerate()
                .map(|(i, (name, x))| mob(i as u32 + 2, name, Vec3::new(0.5 + x, 64.0, 0.5)))
                .collect();
            built = Some((fish, targets));
        });
        let ((mut fish, mut fish_base, mut fish_synced), targets) = built?;
        let seen: Vec<_> = targets
            .iter()
            .map(|(m, base, synced)| {
                m.seen(
                    base,
                    synced.read(),
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                )
            })
            .collect();
        let mut events = Vec::new();
        with_test_world(&seen, |w, _| {
            ai_step(
                &mut fish,
                &mut fish_base,
                &mut fish_synced,
                w,
                level,
                &mut events,
            );
        });
        let expected_health: Vec<_> = targets
            .iter()
            .map(|(_, _, synced)| synced.health())
            .collect();
        let mut mobs: Rows = std::iter::once((fish, fish_base, fish_synced))
            .chain(targets)
            .collect();
        apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());
        Some(
            mobs.0
                .iter()
                .skip(1)
                .zip(expected_health)
                .filter_map(|((_, _, base, synced), health)| {
                    (synced.health() != health).then_some((base.id.get(), health - synced.health()))
                })
                .collect(),
        )
    }

    /// `Pufferfish.aiStep`: a puffed pufferfish stings every mob whose box
    /// meets its own (inflated by 0.3), not only the player, for
    /// `getPuffState() + 1`.
    #[test]
    #[ignore = "daily"]
    fn a_puffed_pufferfish_stings_the_mobs_that_touch_it() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // A pig has no innate armor, so its health loss equals the base damage.
        let Some(half) = stings(level, 1, &[("minecraft:pig", 0.5)]) else {
            return;
        };
        assert_eq!(half, vec![(2, 2.0)], "puff state 1 stings for 1 + 1");
        let full = stings(level, 2, &[("minecraft:pig", 0.5)]).unwrap();
        assert_eq!(full, vec![(2, 3.0)], "puff state 2 stings for 1 + 2");
        assert!(
            stings(level, 0, &[("minecraft:zombie", 0.5)])
                .unwrap()
                .is_empty(),
            "a deflated pufferfish stings nobody"
        );
        assert!(
            stings(level, 2, &[("minecraft:zombie", 1.5)])
                .unwrap()
                .is_empty(),
            "a zombie a block away never touches it"
        );
        // `#not_scary_for_pufferfish`: its tank mates are left alone.
        assert!(
            stings(
                level,
                2,
                &[("minecraft:cod", 0.4), ("minecraft:squid", 0.3)]
            )
            .unwrap()
            .is_empty(),
            "a cod and a squid are not scary"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn pufferfish_sting_parity_scenarios() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        assert!(
            with_test_world(&[], |w, types| {
                let make_mob = |id: u32, name: &str, at: Vec3| {
                    let mob = Mob::new(Arc::new(types.types[name].clone()), 0.0);
                    let base = crate::mobs::living::test_base(&mob, id, at);
                    let synced = MobSyncedWork::for_mob(&mob, None);
                    (mob, base, synced)
                };

                // Scenario 1: Default/legacy behavior
                // Deflated pufferfish (PuffState: 0), cod, or separated mob do not get stung or poisoned.
                {
                    let (mut deflated, mut deflated_base, mut deflated_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    deflated.extra.size = 0;
                    let (pig, pig_base, pig_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
                    let seen = [pig.seen(
                        &pig_base,
                        pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    deflated.tick(
                        &mut deflated_base,
                        &mut deflated_synced,
                        &world,
                        level,
                        &mut events,
                    );
                    assert!(
                        !events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. })),
                        "deflated pufferfish should not emit sting events"
                    );

                    let (mut cod, mut cod_base, mut cod_synced) =
                        make_mob(3, "minecraft:cod", Vec3::new(0.5, 64.0, 0.5));
                    let mut events = Vec::new();
                    cod.tick(&mut cod_base, &mut cod_synced, &world, level, &mut events);
                    assert!(
                        !events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. })),
                        "cod should not emit sting events"
                    );

                    let (mut fish, mut fish_base, mut fish_synced) =
                        make_mob(4, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    fish.extra.size = 2;
                    let (far_pig, far_pig_base, far_pig_synced) =
                        make_mob(5, "minecraft:pig", Vec3::new(5.0, 64.0, 5.0));
                    let seen_far = [far_pig.seen(
                        &far_pig_base,
                        far_pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world_far = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen_far,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    fish.tick(
                        &mut fish_base,
                        &mut fish_synced,
                        &world_far,
                        level,
                        &mut events,
                    );
                    assert!(
                        !events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. })),
                        "separated mob should not be stung"
                    );
                }

                // Scenario 2: Negative cases (invulnerable mob or cooldown mob)
                {
                    // Invulnerable mob
                    let (mut fish, mut fish_base, mut fish_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    fish.extra.size = 2;
                    let (invuln_pig, mut invuln_pig_base, invuln_pig_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
                    invuln_pig_base.flags.insert(BaseFlags::INVULNERABLE);
                    let seen = [invuln_pig.seen(
                        &invuln_pig_base,
                        invuln_pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    fish.tick(&mut fish_base, &mut fish_synced, &world, level, &mut events);
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. }))
                    );
                    let mut mobs: Rows = [
                        (fish, fish_base, fish_synced),
                        (invuln_pig, invuln_pig_base, invuln_pig_synced),
                    ]
                    .into_iter()
                    .collect();
                    apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());
                    assert_eq!(
                        mobs.synced_at(1).health(),
                        10.0,
                        "invulnerable mob takes no damage"
                    );
                    assert!(
                        mobs.mob_at(1).extra.effects.is_empty(),
                        "invulnerable mob receives no poison"
                    );
                    assert!(
                    !events.iter().any(
                        |e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.puffer_fish.sting")
                    ),
                    "no sting sound when hit refused"
                );

                    // Cooldown mob (already in invulnerability timer with higher or equal last_hurt)
                    let (mut fish, mut fish_base, mut fish_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    fish.extra.size = 2;
                    let (mut cooldown_pig, cooldown_pig_base, cooldown_pig_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
                    cooldown_pig.invulnerable = 20;
                    cooldown_pig.last_hurt = 3.0; // Pufferfish deals 1 + 2 = 3.0 <= 3.0
                    let seen = [cooldown_pig.seen(
                        &cooldown_pig_base,
                        cooldown_pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    fish.tick(&mut fish_base, &mut fish_synced, &world, level, &mut events);
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. }))
                    );
                    let mut mobs: Rows = [
                        (fish, fish_base, fish_synced),
                        (cooldown_pig, cooldown_pig_base, cooldown_pig_synced),
                    ]
                    .into_iter()
                    .collect();
                    apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());
                    assert_eq!(
                        mobs.synced_at(1).health(),
                        10.0,
                        "cooldown mob takes no damage"
                    );
                    assert!(
                        mobs.mob_at(1).extra.effects.is_empty(),
                        "cooldown mob receives no poison"
                    );
                    assert!(
                    !events.iter().any(
                        |e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.puffer_fish.sting")
                    ),
                    "no sting sound on cooldown"
                );
                }

                // Scenario 3: Positive case: touching mob gets stung, takes damage puff_state + 1,
                // plays sound, receives poison, and its duration decrements in the same tick if it ticks.
                {
                    let (mut fish, mut fish_base, mut fish_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    fish.extra.size = 2;
                    let (pig, pig_base, pig_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
                    let seen = [pig.seen(
                        &pig_base,
                        pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();

                    // World Tick 1: Fish ticks first
                    fish.tick(&mut fish_base, &mut fish_synced, &world, level, &mut events);
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, MobEvent::PufferfishSting { .. }))
                    );
                    let mut mobs: Rows =
                        [(fish, fish_base, fish_synced), (pig, pig_base, pig_synced)]
                            .into_iter()
                            .collect();
                    apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());

                    // Assertions after fish tick and apply_brain_events:
                    assert_eq!(
                        mobs.synced_at(1).health(),
                        7.0,
                        "pig takes 1 + 2 = 3.0 damage (10 -> 7)"
                    );
                    assert_eq!(mobs.mob_at(1).extra.effects.len(), 1);
                    assert_eq!(mobs.mob_at(1).extra.effects[0].id, "minecraft:poison");
                    assert_eq!(
                        mobs.mob_at(1).extra.effects[0].duration,
                        120,
                        "poison starts at 120 ticks"
                    );
                    assert_eq!(
                        mobs.mob_at(1).extra.effects[0].amplifier,
                        0,
                        "poison amplifier 0"
                    );
                    assert!(
                    events.iter().any(
                        |e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.puffer_fish.sting")
                    ),
                    "sting sound emitted"
                );

                    // World Tick 1 continued: Pig ticks later in the same level tick
                    let fish_seen = [mobs.seen_at(0)];
                    let world_for_pig = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &fish_seen,
                        ..w.clone()
                    };
                    let mut pig_events = Vec::new();
                    let (pig, pig_base, pig_synced) = mobs.at_mut(1);
                    pig.tick(pig_base, pig_synced, &world_for_pig, level, &mut pig_events);
                    assert_eq!(
                        pig.extra.effects[0].duration, 119,
                        "poison duration decrements from 120 to 119 in same level tick"
                    );

                    // World Tick 2: Pig ticks on second level tick
                    pig.tick(pig_base, pig_synced, &world_for_pig, level, &mut pig_events);
                    assert_eq!(
                        pig.extra.effects[0].duration, 118,
                        "poison duration decrements from 119 to 118 on second level tick"
                    );
                }

                // Scenario 4: Boundary/edge cases: AI and NoAI; multiple touching mobs
                {
                    // NoAI fish and NoAI target
                    let (mut noai_fish, mut noai_fish_base, mut noai_fish_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    noai_fish_synced.set_no_ai(true);
                    noai_fish.extra.size = 2;
                    let (noai_pig, noai_pig_base, mut noai_pig_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
                    noai_pig_synced.set_no_ai(true);
                    let seen = [noai_pig.seen(
                        &noai_pig_base,
                        noai_pig_synced.read(),
                        &crate::mobs::EmptyRides,
                        None,
                        &crate::items::Items::empty(),
                    )];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    noai_fish.tick(
                        &mut noai_fish_base,
                        &mut noai_fish_synced,
                        &world,
                        level,
                        &mut events,
                    );
                    let mut mobs: Rows = [
                        (noai_fish, noai_fish_base, noai_fish_synced),
                        (noai_pig, noai_pig_base, noai_pig_synced),
                    ]
                    .into_iter()
                    .collect();
                    apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());
                    assert_eq!(mobs.synced_at(1).health(), 7.0);
                    assert_eq!(mobs.mob_at(1).extra.effects[0].duration, 120);
                    let fish_seen = [mobs.seen_at(0)];
                    let world_for_pig = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &fish_seen,
                        ..w.clone()
                    };
                    let mut pig_events = Vec::new();
                    let (pig, pig_base, pig_synced) = mobs.at_mut(1);
                    pig.tick(pig_base, pig_synced, &world_for_pig, level, &mut pig_events);
                    assert_eq!(
                        pig.extra.effects[0].duration, 119,
                        "NoAI pig decrements poison duration to 119 on tick 1"
                    );
                    pig.tick(pig_base, pig_synced, &world_for_pig, level, &mut pig_events);
                    assert_eq!(
                        pig.extra.effects[0].duration, 118,
                        "NoAI pig decrements poison duration to 118 on tick 2"
                    );

                    // Multiple touching mobs: two pigs touching fish simultaneously
                    let (mut fish, mut fish_base, mut fish_synced) =
                        make_mob(1, "minecraft:pufferfish", Vec3::new(0.5, 64.0, 0.5));
                    fish.extra.size = 2;
                    let (pig_a, pig_a_base, pig_a_synced) =
                        make_mob(2, "minecraft:pig", Vec3::new(0.6, 64.0, 0.5));
                    let (pig_b, pig_b_base, pig_b_synced) =
                        make_mob(3, "minecraft:pig", Vec3::new(0.4, 64.0, 0.5));
                    let seen = [
                        pig_a.seen(
                            &pig_a_base,
                            pig_a_synced.read(),
                            &crate::mobs::EmptyRides,
                            None,
                            &crate::items::Items::empty(),
                        ),
                        pig_b.seen(
                            &pig_b_base,
                            pig_b_synced.read(),
                            &crate::mobs::EmptyRides,
                            None,
                            &crate::items::Items::empty(),
                        ),
                    ];
                    let world = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        goal_host: None,
                        others: &seen,
                        ..w.clone()
                    };
                    let mut events = Vec::new();
                    fish.tick(&mut fish_base, &mut fish_synced, &world, level, &mut events);
                    let stings: Vec<_> = events
                        .iter()
                        .filter(|e| matches!(e, MobEvent::PufferfishSting { .. }))
                        .collect();
                    assert_eq!(stings.len(), 2, "both touching pigs stung");
                    let mut mobs: Rows = [
                        (fish, fish_base, fish_synced),
                        (pig_a, pig_a_base, pig_a_synced),
                        (pig_b, pig_b_base, pig_b_synced),
                    ]
                    .into_iter()
                    .collect();
                    apply_brain_events(&mut mobs, level, &mut events, 0, TeamsView::empty());
                    assert_eq!(mobs.synced_at(1).health(), 7.0, "pig A damaged");
                    assert_eq!(mobs.synced_at(2).health(), 7.0, "pig B damaged");
                    assert_eq!(
                        mobs.mob_at(1).extra.effects[0].duration,
                        120,
                        "pig A receives poison"
                    );
                    assert_eq!(
                        mobs.mob_at(2).extra.effects[0].duration,
                        120,
                        "pig B receives poison"
                    );
                }
            }),
            "vanilla data is missing"
        );
    }

    /// `Pufferfish.PufferfishPuffGoal.canUse` targets players with
    /// `TargetingConditions.forNonCombat()`, which never picks a spectator.
    #[test]
    #[ignore = "daily"]
    fn a_spectator_does_not_puff_a_pufferfish() {
        use crate::mobs::world::{test_player, with_test_world};
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:pufferfish"].clone());
            for spectator in [false, true] {
                let mut world = w.clone();
                let mut p = test_player(Vec3::new(0.5, 64.0, 0.5));
                p.spectator = spectator;
                world.player = Some(p);
                let mut fish = Mob::new(kind.clone(), 0.0);
                let mut fish_base =
                    crate::mobs::living::test_base(&fish, 1, Vec3::new(0.5, 64.0, 0.5));
                let mut fish_synced = MobSyncedWork::for_mob(&fish, None);
                fish_synced.set_no_gravity(true);
                fish.ai.goals.add(1, PufferfishPuff);
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base: &mut fish_base,
                    synced: &mut fish_synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut fish.ai.goals);
                goals.tick(&mut fish, &mut cx);
                outcomes.push(goals.is_running("PufferfishPuff"));
                fish.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a survival player puffs it; a spectator does not"
        );
    }
}

#[cfg(test)]
mod squid_tests {
    use super::*;
    use std::sync::Arc;

    /// `Squid.aiStep`: sinking velocity on land is applied even when NoAI skips server AI (#14467).
    #[test]
    fn noai_squid_sinks_in_squid_ai_step() {
        let mut k = crate::mobs::sensor_scan_tests::kind();
        let km = Arc::make_mut(&mut k);
        km.id = "minecraft:squid".into();
        km.species = Species::Squid;
        km.gravity = 0.08;
        let mut squid = Mob::new(k, 0.0);
        let mut squid_base = crate::mobs::living::test_base(&squid, 1, Vec3::ZERO);
        let mut squid_synced = MobSyncedWork::for_mob(&squid, None);
        squid_synced.set_no_ai(true);
        squid_ai_step(&mut squid, &mut squid_base, squid_synced.read());
        assert_eq!(
            squid_base.velocity,
            Vec3::new(0.0, -0.0784000015258789, 0.0)
        );
    }

    /// The same sinking velocity through a whole mob tick in a world.
    #[test]
    #[ignore = "daily"]
    fn noai_squid_on_land_sets_sinking_velocity() {
        use crate::mobs::world::with_test_world;
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:squid"].clone());
                let mut squid = Mob::new(kind, 0.0);
                let mut squid_base =
                    crate::mobs::living::test_base(&squid, 1, Vec3::new(0.5, 64.0, 0.5));
                let mut squid_synced = MobSyncedWork::for_mob(&squid, None);
                squid_synced.set_no_ai(true);
                squid.tick(
                    &mut squid_base,
                    &mut squid_synced,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                );
                assert_eq!(
                    squid_base.velocity,
                    Vec3::new(0.0, -0.0784000015258789, 0.0)
                );
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod countdown_tests;
#[cfg(test)]
mod pufferfish_sound_tests;

#[cfg(test)]
mod tadpole_flop_tests {
    use super::*;
    use crate::mobs::world::with_resource_test_world;
    use crate::mobs::{MobWorld, TestMob};
    use std::sync::Arc;

    fn after_air_travel(y: f64) -> f64 {
        (y - 0.08) * f64::from(0.98_f32)
    }

    fn stone_floor(
        world: &mut crate::world::World,
        registry: &sunrise_world::registry::BlockRegistry,
    ) {
        for (cx, cz) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in -2..=3 {
            for z in -2..=3 {
                world.set(x, 0, z, stone).unwrap();
            }
        }
    }

    fn flop_sounds(events: &[MobEvent]) -> Vec<([f64; 3], f32)> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound("entity.tadpole.flop", at, volume, _) => Some((*at, *volume)),
                _ => None,
            })
            .collect()
    }

    /// #7486: reloaded tadpole lands on tick 2 and flops before travel on tick 3.
    #[test]
    #[ignore = "daily"]
    fn a_reloaded_tadpole_flops_before_travel_with_the_motion_it_had() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let ran = with_resource_test_world(&root, &[], true, true, stone_floor, |w, types| {
            let none: [crate::mobs::Seen; 0] = [];
            let world = MobWorld {
                side: crate::motion::dry_side(),
                variant_tables: None,
                goal_host: None,
                others: &none,
                ..w.clone()
            };
            let mut m = TestMob::new(
                1,
                Arc::new(types.types["minecraft:tadpole"].clone()),
                Vec3::new(0.0, 1.0, 0.0),
                0.0,
            );
            m.base.flags.remove(BaseFlags::ON_GROUND);
            m.persistent = true;
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();

            m.tick(&world, level, &mut events);
            assert_eq!(
                m.base.velocity,
                Vec3::new(0.0, after_air_travel(0.0), 0.0),
                "a zero-motion move cannot collide, so the first tick only falls"
            );
            assert!(!m.base.flags.contains(BaseFlags::ON_GROUND));

            events.clear();
            m.tick(&world, level, &mut events);
            assert_eq!(
                m.base.velocity,
                Vec3::new(0.0, after_air_travel(0.0), 0.0),
                "the landing zeroes the fall, so only gravity is left"
            );
            assert!(
                m.base.flags.contains(BaseFlags::ON_GROUND),
                "the second tick's fall lands it"
            );
            assert!(
                flop_sounds(&events).is_empty(),
                "the tick that ends on the floor has not flopped yet"
            );

            let falling = m.base.velocity.y;
            events.clear();
            m.tick(&world, level, &mut events);
            assert_eq!(
                m.base.velocity.y,
                after_air_travel(falling + f64::from(0.4_f32)),
                "the hop is part of this tick's motion"
            );
            let drag = f64::from(0.91_f32);
            assert_eq!(m.base.velocity.x, drag * m.base.position().x);
            assert_eq!(m.base.velocity.z, drag * m.base.position().z);
            assert!(
                m.base.position().x.abs() <= 0.05 && m.base.position().z.abs() <= 0.05,
                "two floats of `(nextFloat() * 2 - 1) * 0.05`"
            );
            assert_eq!(
                flop_sounds(&events),
                vec![([0.0, 1.0, 0.0], 1.0)],
                "makeSound at the feet, before the travel moves it"
            );
            assert!(!m.base.flags.contains(BaseFlags::ON_GROUND));
            assert_eq!(m.ground.supporting_block, None);
            assert!(!m.ground.on_ground_no_blocks);
        });
        assert!(ran, "vanilla data is missing");
    }

    #[test]
    #[ignore = "daily"]
    fn a_noai_fish_on_land_still_flops() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let ran = with_resource_test_world(&root, &[], true, true, stone_floor, |w, types| {
            let none: [crate::mobs::Seen; 0] = [];
            let world = MobWorld {
                side: crate::motion::dry_side(),
                variant_tables: None,
                goal_host: None,
                others: &none,
                ..w.clone()
            };
            let mut m = TestMob::new(
                1,
                Arc::new(types.types["minecraft:tadpole"].clone()),
                Vec3::new(1.5, 1.0, 1.5),
                0.0,
            );
            m.synced.set_no_ai(true);
            m.persistent = true;
            m.base.flags.insert(BaseFlags::ON_GROUND);
            m.ground.on_ground_no_blocks = true;
            m.ground.supporting_block = Some(sunrise_core::position::BlockPos::new(1, 0, 1));
            m.vertical_collision_below = true;
            let mut events = Vec::new();
            m.tick(
                &world,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
            assert_eq!(flop_sounds(&events).len(), 1, "a NoAI tadpole flops");
            assert!(m.base.velocity.y > 0.0, "the hop is in its motion");
            assert!(!m.base.flags.contains(BaseFlags::ON_GROUND));
            assert_eq!(m.ground.supporting_block, None);
            assert!(!m.ground.on_ground_no_blocks);
        });
        assert!(ran, "vanilla data is missing");
    }
}
