//! Slimes and magma cubes (`AbstractCubeMob`): sized bodies, hopping
//! movement (`CubeMobMoveControl`), random directions, contact damage,
//! squish animation and splitting.
use super::{
    Damage, Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, Species, Who,
    anim::{Poses, State},
    control::{MoveKind, Operation, rotlerp},
    goals::{Cx, Goal, JUMP, LOOK, MOVE, NearestTarget, Prey, goal_clone, reduced},
};
use crate::store::base::{BaseFlags, EntityBase};
use sunrise_core::{
    geometry::{Vec3, trig},
    random::RandomSource,
};

#[cfg(test)]
#[path = "cube_spawn_size_tests.rs"]
mod cube_spawn_size_tests;

// AnimState slots.
const SQUISH: usize = 0;
const TARGET_SQUISH: usize = 1;

/// `AbstractCubeMob.setSize`'s accepted bounds, shared with sulfur cubes.
pub const SIZES: std::ops::RangeInclusive<i32> = 1..=127;

pub fn register(m: &mut Mob) {
    if m.species() == Species::SulfurCube {
        return super::sulfur_cube::register(m);
    }
    m.ai.goals.add(1, CubeFloat);
    m.ai.goals.add(2, CubeAttack { tired: 0 });
    m.ai.goals.add(
        4,
        CubeRandomDirection {
            degrees: 0.0,
            next: 0,
        },
    );
    m.ai.goals.add(5, CubeKeepJumping);
    m.ai.targets.add(
        1,
        NearestTarget::new(Prey::Player, true)
            .interval(10)
            .when(|_, base, w| {
                w.selected_player()
                    .is_some_and(|p| (p.position.y - base.position().y).abs() <= 4.0)
            }),
    );
    m.ai.targets
        .add(3, NearestTarget::species(&[Species::IronGolem], true));
    m.ai.mov.kind = MoveKind::Custom;
    m.ai.nav.can_float = true;
    m.extra.vector[0] = f64::from(180.0 * m.previous_yaw / std::f32::consts::PI);
    apply_size(m, 1);
}
/// AbstractCubeMob.setSize(size, true): the max health (size^2), movement
/// speed (0.2 + 0.1 * size, in floats) and attack damage (size) bases, a
/// magma cube's armor, then the health back to the max. The size is clamped
/// to [`SIZES`] for all but the armor: `MagmaCube.setSize` sets it to the
/// requested size * 3, unclamped.
pub fn set_size(m: &mut Mob, synced: &mut MobSyncedWork, requested: i32) {
    apply_size(m, requested);
    synced.set_health(super::finalize::max_health(m));
}
/// `setSize` without the health reset, for a mob whose synced work starts at its max health.
fn apply_size(m: &mut Mob, requested: i32) {
    use super::finalize::{Attr, set_base};
    let size = requested.clamp(*SIZES.start(), *SIZES.end());
    m.extra.size = size;
    set_base(m, Attr::MaxHealth, f64::from(size * size));
    set_base(
        m,
        Attr::MovementSpeed,
        f64::from(0.2f32 + 0.1f32 * size as f32),
    );
    set_base(m, Attr::AttackDamage, f64::from(size));
    if m.species() == super::Species::MagmaCube {
        set_base(m, Attr::Armor, f64::from(requested.wrapping_mul(3)));
    }
}
/// `AbstractCubeMob.getSplitCount`, including the sulfur cube override.
pub fn split_count(m: &mut Mob) -> u32 {
    if m.species() == Species::SulfurCube {
        super::sulfur_cube::split_count(m) as u32
    } else {
        (2 + m.random.next_int_bound(3).unwrap_or(0)) as u32
    }
}

/// `ConversionType.SPLIT_ON_DEATH` and `setUpSplitCube` for one child.
pub fn split_child(
    parent: &mut Mob,
    parent_base: &EntityBase,
    parent_synced: MobSyncedRef<'_>,
    child: &mut Mob,
    child_base: &mut EntityBase,
    child_synced: &mut MobSyncedWork,
    index: u32,
) {
    super::conversion::common(
        parent,
        parent_base,
        parent_synced,
        child,
        child_base,
        child_synced,
        false,
    );
    let offset = parent.width() / 2.0;
    let xd = (index % 2) as f32 - 0.5;
    let zd = (index / 2) as f32 - 0.5;
    let at = Vec3::new(
        parent_base.position().x + f64::from(xd * offset),
        parent_base.position().y + 0.5,
        parent_base.position().z + f64::from(zd * offset),
    );
    super::set_base_position(child_base, at);
    child.previous = at;
    if parent.species() == Species::SulfurCube {
        super::sulfur_cube::set_size(child, child_synced, parent.extra.size / 2, true);
        super::finalize::set_baby(child, child_base, child_synced, true);
    } else {
        set_size(child, child_synced, parent.extra.size / 2);
    }
    let yaw = parent.random.next_float() * 360.0;
    child_base.yaw = yaw;
    child.previous_yaw = yaw;
    child.body_yaw = yaw;
    child.previous_body_yaw = yaw;
    child.head_yaw = yaw;
    child.previous_head_yaw = yaw;
}

/// AbstractCubeMob.setSpawnSize: a scale of 0 to 2, and below 2 one more when
/// `nextFloat() < 0.5 * getSpecialMultiplier()` (the float is drawn for every
/// scale below 2, whatever the multiplier), so sizes 1, 2 or 4.
pub fn finalize(m: &mut Mob, synced: &mut MobSyncedWork, special: f32, r: &mut impl RandomSource) {
    let mut scale = r.next_int_bound(3).unwrap_or(0);
    if scale < 2 && r.next_float() < 0.5 * special {
        scale += 1;
    }
    set_size(m, synced, 1 << scale);
}
fn tiny(m: &Mob) -> bool {
    m.extra.size <= 1
}
fn can_deal_damage(m: &Mob) -> bool {
    // SulfurCube.canDealDamage: never.
    m.species() == Species::MagmaCube || !tiny(m) && m.species() != Species::SulfurCube
}
fn jump_delay(m: &mut Mob) -> i32 {
    let base = m.random.next_int_bound(20).unwrap_or(0) + 10;
    if m.species() == Species::MagmaCube {
        base * 4
    } else {
        base
    }
}
fn sound_pitch(m: &mut Mob) -> f32 {
    let adjust = if tiny(m) { 1.4 } else { 0.8 };
    ((m.random.next_float() - m.random.next_float()) * 0.2 + 1.0) * adjust
}
/// CubeMobMoveControl.tick
pub fn move_control(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    // SulfurCubeMobMoveControl: still while holding a block.
    if m.species() == Species::SulfurCube && super::sulfur_cube::has_body(m) {
        return;
    }
    let want = m.extra.vector[0] as f32;
    base.yaw = rotlerp(base.yaw, want, 90.0);
    m.head_yaw = base.yaw;
    m.body_yaw = base.yaw;
    if m.ai.mov.operation != Operation::MoveTo {
        m.ai.zza = 0.0;
        return;
    }
    m.ai.mov.operation = Operation::Wait;
    let speed = (m.ai.mov.speed_modifier * m.movement_speed(synced)) as f32;
    if base.flags.contains(BaseFlags::ON_GROUND) {
        m.set_speed(speed);
        let delay = m.extra.counter;
        m.extra.counter -= 1;
        if delay <= 0 {
            m.extra.counter = jump_delay(m);
            if m.extra.flag {
                m.extra.counter /= 3;
            }
            m.ai.jump = true;
            let jump = match (m.species(), tiny(m)) {
                (Species::MagmaCube, _) => "entity.magma_cube.jump",
                (Species::SulfurCube, _) => super::sulfur_cube::jump_sound(m),
                (_, true) => "entity.slime.jump_small",
                _ => "entity.slime.jump",
            };
            let pitch = sound_pitch(m);
            let vol = super::ai::sound_volume(m);
            events.push(MobEvent::Sound(
                jump,
                m.center(base).components(),
                vol,
                pitch,
            ));
        } else {
            m.ai.xxa = 0.0;
            m.ai.zza = 0.0;
            m.set_speed(0.0);
        }
    } else {
        m.set_speed(speed);
    }
}
pub(super) fn set_direction(m: &mut Mob, y_rot: f32, aggressive: bool) {
    m.extra.vector[0] = f64::from(y_rot);
    m.extra.flag = aggressive;
}
pub(super) fn set_wanted(m: &mut Mob, speed: f64) {
    m.ai.mov.speed_modifier = speed;
    m.ai.mov.operation = Operation::MoveTo;
}
/// `SlimeMoveControl.setDirection(yRot, aggressive)` then `setWantedMovement(speed)`,
/// for a mod: false, with nothing changed, unless the mob is a cube mob
/// (slime, magma cube or sulfur cube).
pub fn steer(m: &mut Mob, y_rot: f32, aggressive: bool, speed: f64) -> bool {
    if !matches!(
        m.species(),
        Species::Slime | Species::MagmaCube | Species::SulfurCube
    ) {
        return false;
    }
    set_direction(m, y_rot, aggressive);
    set_wanted(m, speed);
    true
}
/// AbstractCubeMob.jumpFromGround (and MagmaCube's size boost).
pub fn jump(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) {
    let boost = if m.species() == Species::MagmaCube {
        m.extra.size as f32 * 0.1
    } else {
        0.0
    };
    base.velocity.y = f64::from(m.jump_power(base, synced, w) + boost);
}
/// `AbstractCubeMob.tick`'s landing splash: crumbs of goo (or flames) around
/// the cube's feet, drawn by the side that ticks the mob.
fn landing_splash(m: &mut Mob, base: &EntityBase, events: &mut Vec<MobEvent>) {
    let size = m.width() * 2.0;
    let radius = size / 2.0;
    let kind = match m.species() {
        Species::MagmaCube => "flame",
        Species::SulfurCube => "sulfur_cube_goo",
        _ => "item_slime",
    };
    let mut i = 0;
    while (i as f32) < size * 16.0 {
        let dir = m.random.next_float() * std::f64::consts::TAU as f32;
        let d = m.random.next_float() * 0.5 + 0.5;
        let xd = trig::sin(f64::from(dir)) * radius * d;
        let zd = trig::cos(f64::from(dir)) * radius * d;
        events.push(MobEvent::Particles {
            kind,
            at: [
                base.position().x + f64::from(xd),
                base.position().y,
                base.position().z + f64::from(zd),
            ],
            count: 0,
        });
        i += 1;
    }
}
/// `AbstractCubeMob.tick` on a client of a server: the squish scale (`oSquish`,
/// the step toward `targetSquish`, the land and takeoff targets, then
/// `decreaseSquish`) and the landing splash follow the on-ground flag the
/// server sends. The squish sound stays the server's broadcast.
pub fn client_tick(m: &mut Mob, base: &EntityBase, events: &mut Vec<MobEvent>) {
    if m.species() == Species::SulfurCube {
        super::sulfur_cube::client_tick(m);
    }
    // `AbstractCubeMob.tick`: `oSquish = squish`, then squish toward the target.
    m.anim.vo[SQUISH] = m.anim.v[SQUISH];
    m.anim.v[SQUISH] += (m.anim.v[TARGET_SQUISH] - m.anim.v[SQUISH]) * 0.5;
    let was = m.extra.flag2;
    let on_ground = base.flags.contains(BaseFlags::ON_GROUND);
    if on_ground && !was {
        landing_splash(m, base, events);
        m.anim.v[TARGET_SQUISH] = -0.5;
    } else if !on_ground && was {
        m.anim.v[TARGET_SQUISH] = 1.0;
    }
    m.extra.flag2 = on_ground;
    // `AbstractCubeMob.decreaseSquish`; `MagmaCube` multiplies by 0.9.
    m.anim.v[TARGET_SQUISH] *= if m.species() == Species::MagmaCube {
        0.9
    } else {
        0.6
    };
}
/// AbstractCubeMob.tick squish and landing sounds, plus contact damage.
pub fn ai_step(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    let v = &mut m.anim.v;
    v[SQUISH] += (v[TARGET_SQUISH] - v[SQUISH]) * 0.5;
    let was = m.extra.flag2;
    let on_ground = base.flags.contains(BaseFlags::ON_GROUND);
    if on_ground && !was {
        landing_splash(m, base, events);
        let squish = match (m.species(), tiny(m)) {
            (Species::SulfurCube, _) => super::sulfur_cube::squish_sound(m),
            (Species::MagmaCube, true) => "entity.magma_cube.squish_small",
            (Species::MagmaCube, false) => "entity.magma_cube.squish",
            (_, true) => "entity.slime.squish_small",
            _ => "entity.slime.squish",
        };
        let pitch = ((m.random.next_float() - m.random.next_float()) * 0.2 + 1.0) / 0.8;
        let vol = super::ai::sound_volume(m);
        events.push(MobEvent::Sound(
            squish,
            m.center(base).components(),
            vol,
            pitch,
        ));
        m.anim.v[TARGET_SQUISH] = -0.5;
    } else if !on_ground && was {
        m.anim.v[TARGET_SQUISH] = 1.0;
    }
    m.extra.flag2 = on_ground;
    m.anim.v[TARGET_SQUISH] *= if m.species() == Species::MagmaCube {
        0.9
    } else {
        0.6
    };
    // playerTouch -> dealDamage
    if can_deal_damage(m)
        && !synced.no_ai()
        && synced.alive()
        && let Some(p) = w.selected_player()
        && p.alive
        && !p.creative
        && crate::scoreboard::teams_allow_damage(
            w.teams.of(Who::Mob(base.id.get())),
            w.teams.of(Who::Player),
        )
        // Player.touch: entities within the player's box grown by (1, 0.5, 1).
        && m.bounds(base).intersects(p.bounds.inflate(Vec3::new(1.0, 0.5, 1.0)))
    {
        // isWithinMeleeAttackRange, with what the cube holds.
        if w.target_info(Who::Player)
            .is_some_and(|t| m.melee_reaches(base, synced, w, t.hitbox))
            && m.sees(base, w, Who::Player)
        {
            events.push(w.route_player_event(MobEvent::CubeHurtPlayer {
                cube: base.id.get(),
                amount: attack_damage(m),
                from: base.position().components(),
            }));
        }
    }
    hurt_touching_golems(m, base, synced, w, events);
}
/// `AbstractCubeMob.tick` runs without AI too (only `serverAiStep` is
/// skipped): the squish, the landing splash and `wasOnGround`. Contact damage
/// inside `ai_step` is already gated on NoAI.
pub fn no_ai_tick(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if matches!(
        m.species(),
        Species::Slime | Species::MagmaCube | Species::SulfurCube
    ) {
        ai_step(m, base, synced, w, events);
    }
}
/// `AbstractCubeMob.getAttackDamage`: the attack damage attribute, plus 2 for
/// a magma cube (`MagmaCube.getAttackDamage`).
fn attack_damage(m: &Mob) -> f32 {
    m.attrs.attack_damage
        + if m.species() == Species::MagmaCube {
            2.0
        } else {
            0.0
        }
}
/// `AbstractCubeMob.push(entity)`: an iron golem whose `pushEntities` takes
/// this cube (its box overlaps the cube's, `EntitySelector.pushableBy`) gets
/// `dealDamage`: alive, `doTeamsAllowDamage`, `isWithinMeleeAttackRange`
/// (true for overlapping boxes unless a held spear's minimum range refuses
/// them) and `hasLineOfSight`, then a
/// `mobAttack` hit for `getAttackDamage`.
fn hurt_touching_golems(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    // canDealDamage also needs Mob.isEffectiveAi: a NoAI cube never hurts.
    if !can_deal_damage(m) || synced.no_ai() || !synced.alive() {
        return;
    }
    let bounds = m.bounds(base);
    let own = w.teams.of(Who::Mob(base.id.get()));
    let pushable = m.pushable_on(
        synced,
        m.on_climbable(base, synced, w),
        base.id.get(),
        w.rides,
    );
    let golems: Vec<u32> = w
        .others_near(bounds)
        .filter(|o| {
            let theirs = w.teams.of(Who::Mob(o.id));
            o.id != base.id.get()
                && o.species == Species::IronGolem
                && o.alive
                && o.bounds.intersects(bounds)
                && m.melee_reaches(base, synced, w, o.hitbox)
                && crate::scoreboard::pushable_by(theirs, own, pushable)
                && crate::scoreboard::teams_allow_damage(own, theirs)
        })
        .map(|o| o.id)
        .collect();
    let from = base.position().components();
    for golem in golems {
        if m.sees(base, w, Who::Mob(golem)) {
            events.push(MobEvent::CubeHurtMob {
                cube: base.id.get(),
                target: golem,
                amount: attack_damage(m),
                source: Damage::mob(base.id.get(), from),
            });
        }
    }
}
/// MagmaCubeModel.setupAnim (slimes have no animation).
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    if m.species() == Species::MagmaCube {
        let squish = m.anim.lerp(SQUISH, s.partial).max(0.0);
        for i in 0..8 {
            p.get(&format!("cube{i}"))[1] = -((4 - i) as f32) * squish * 1.7;
        }
    }
}
/// AbstractCubeMobRenderer.scale: size with squash and stretch.
pub fn scale(m: &Mob, alpha: f32) -> glam::Mat4 {
    let size = m.extra.size.max(1) as f32;
    let squish = m.anim.lerp(SQUISH, alpha) / (size * 0.5 + 1.0);
    let w = 1.0 / (squish + 1.0);
    let mut t = glam::Mat4::IDENTITY;
    if m.species() == Species::Slime {
        t = glam::Mat4::from_scale(glam::Vec3::splat(0.999))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.001, 0.0));
    }
    t * glam::Mat4::from_scale(glam::Vec3::new(w * size, 1.0 / w * size, w * size))
}
/// CubeMobFloatGoal
#[derive(Clone, Debug)]
pub(super) struct CubeFloat;
impl Goal for CubeFloat {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.is_in_liquid(cx.base)
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        if m.random.next_float() < 0.8 {
            m.ai.jump = true;
        }
        set_wanted(m, 1.2);
    }
}
/// CubeMobAttackGoal: face the target and hop at it for up to 300 ticks.
#[derive(Clone, Debug)]
struct CubeAttack {
    tired: i32,
}
impl Goal for CubeAttack {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.target_info(cx.w)
            .is_some_and(|t| t.alive && !(t.is_player && t.creative))
    }
    #[inline]
    fn start(&mut self, _: &mut Mob, _: &mut Cx) {
        self.tired = reduced(300);
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m
            .target_info(cx.w)
            .is_some_and(|t| t.alive && !(t.is_player && t.creative))
        {
            return false;
        }
        self.tired -= 1;
        self.tired > 0
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(t) = m.target_info(cx.w) {
            m.turn_to(cx.base, [t.position.x, t.eye_y, t.position.z], 10.0, 10.0);
        }
        let (yaw, aggressive) = (cx.base.yaw, can_deal_damage(m));
        set_direction(m, yaw, aggressive);
    }
}
/// CubeMobRandomDirectionGoal
#[derive(Clone, Debug, Default)]
pub(super) struct CubeRandomDirection {
    degrees: f32,
    next: i32,
}
impl Goal for CubeRandomDirection {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target.is_none()
            && (cx.base.flags.contains(BaseFlags::ON_GROUND)
                || m.is_in_liquid(cx.base)
                || m.has_effect("minecraft:levitation"))
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        self.next -= 1;
        if self.next <= 0 {
            self.next = reduced(40 + m.random.next_int_bound(60).unwrap_or(0));
            self.degrees = m.random.next_int_bound(360).unwrap_or(0) as f32;
        }
        set_direction(m, self.degrees, false);
    }
}
/// CubeMobKeepOnJumpingGoal
#[derive(Clone, Debug)]
pub(super) struct CubeKeepJumping;
impl Goal for CubeKeepJumping {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        // `CubeMobKeepOnJumpingGoal.canUse`: not while it is a passenger.
        !m.extra.passenger
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
        set_wanted(m, 1.0);
    }
}

#[cfg(test)]
mod golem_touch_tests {
    use super::*;
    use crate::mobs::TestMob;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn split_uses_parent_random_and_width_for_both_cube_types() {
        assert!(
            with_test_world(&[], |_, types| {
                for kind in ["minecraft:slime", "minecraft:magma_cube"] {
                    let ty = Arc::new(types.types[kind].clone());
                    let mut parent = TestMob::new(1, ty.clone(), Vec3::new(10.0, 64.0, 20.0), 0.0);
                    set_size(&mut parent.mob, &mut parent.synced, 4);
                    parent.random = sunrise_core::random::LegacyRandom::new(0);
                    assert_eq!(split_count(&mut parent), 2);
                    for (i, bits) in [(0, 13_949_265), (1, 4_035_531)] {
                        let mut child =
                            TestMob::new(i + 2, ty.clone(), parent.base.position(), 0.0);
                        split_child(
                            &mut parent.mob,
                            &parent.base,
                            parent.synced.read(),
                            &mut child.mob,
                            &mut child.base,
                            &mut child.synced,
                            i,
                        );
                        let x = if i == 0 { -0.52_f32 } else { 0.52_f32 };
                        assert_eq!(
                            child.base.position(),
                            Vec3::new(10.0 + f64::from(x), 64.5, 20.0 - f64::from(0.52_f32))
                        );
                        assert_eq!(child.base.yaw, (bits as f32 / 16_777_216.0) * 360.0);
                        assert_eq!(child.extra.size, 2);
                    }
                    assert_eq!(parent.random.state(), 67_704_983_304_270);
                }
            }),
            "vanilla data is missing"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn sulfur_split_has_fixed_count_and_draws_only_yaws() {
        assert!(
            with_test_world(&[], |_, types| {
                let ty = Arc::new(types.types["minecraft:sulfur_cube"].clone());
                let mut parent = TestMob::new(1, ty.clone(), Vec3::ZERO, 0.0);
                super::super::sulfur_cube::set_size(&mut parent.mob, &mut parent.synced, 2, true);
                parent.random = sunrise_core::random::LegacyRandom::new(0);
                assert_eq!(split_count(&mut parent), 2);
                assert_eq!(parent.random.state(), 25_214_903_917);
                let mut child = TestMob::new(2, ty, parent.base.position(), 0.0);
                split_child(
                    &mut parent.mob,
                    &parent.base,
                    parent.synced.read(),
                    &mut child.mob,
                    &mut child.base,
                    &mut child.synced,
                    0,
                );
                assert_eq!(child.base.yaw, (12_263_604_f32 / 16_777_216.0) * 360.0);
                assert_eq!(parent.random.state(), 205_749_139_540_596);
                assert_eq!(child.extra.size, 1);
                assert!(child.is_baby());
            }),
            "vanilla data is missing"
        );
    }

    /// The golems a cube of this kind and size, `x` blocks east of an iron
    /// golem, hurts in one `ai_step`, and the damage.
    fn hits(name: &str, size: i32, x: f64) -> Option<Vec<(u32, f32)>> {
        hits_with(name, size, x, false)
    }
    fn hits_with(name: &str, size: i32, x: f64, no_ai: bool) -> Option<Vec<(u32, f32)>> {
        let mut out = None;
        with_test_world(&[], |_, types| {
            let mob = |id: u32, name: &str, at: Vec3| {
                TestMob::new(id, Arc::new(types.types[name].clone()), at, 0.0)
            };
            let golem = mob(2, "minecraft:iron_golem", Vec3::new(0.5, 64.0, 0.5));
            let mut cube = mob(1, name, Vec3::new(0.5 + x, 64.0, 0.5));
            set_size(&mut cube.mob, &mut cube.synced, size);
            cube.synced.set_no_ai(no_ai);
            out = Some((
                cube,
                golem.seen(
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                ),
            ));
        });
        let (mut cube, golem) = out?;
        let mut events = Vec::new();
        with_test_world(&[golem], |w, _| {
            ai_step(
                &mut cube.mob,
                &cube.base,
                cube.synced.read(),
                w,
                &mut events,
            )
        });
        Some(
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::CubeHurtMob {
                        cube: 1,
                        target,
                        amount,
                        source,
                    } => {
                        assert_eq!(source.attacker, Some(Who::Mob(1)));
                        Some((*target, *amount))
                    }
                    _ => None,
                })
                .collect(),
        )
    }

    /// `AbstractCubeMob.push`: a slime or magma cube the iron golem bumps
    /// into hurts it like a touching player (#3513), for `getAttackDamage`;
    /// a tiny slime (`canDealDamage`) and a cube clear of the golem do not.
    #[test]
    #[ignore = "daily"]
    fn a_cube_touching_an_iron_golem_hurts_it() {
        let Some(slime) = hits("minecraft:slime", 2, 1.0) else {
            return;
        };
        assert_eq!(slime, vec![(2, 2.0)], "a size 2 slime hits the golem for 2");
        let magma = hits("minecraft:magma_cube", 4, 1.5).unwrap();
        assert_eq!(magma, vec![(2, 6.0)], "a size 4 magma cube hits for 4 + 2");
        let tiny = hits("minecraft:magma_cube", 1, 0.9).unwrap();
        assert_eq!(
            tiny,
            vec![(2, 3.0)],
            "a tiny magma cube still hits for 1 + 2"
        );
        assert!(
            hits("minecraft:slime", 1, 0.9).unwrap().is_empty(),
            "a tiny slime never hurts"
        );
        assert!(
            hits("minecraft:slime", 2, 3.0).unwrap().is_empty(),
            "the golem is out of touch"
        );
        assert!(
            hits_with("minecraft:slime", 2, 1.0, true)
                .unwrap()
                .is_empty(),
            "a NoAI cube is not isEffectiveAi, so it cannot deal damage"
        );
    }

    /// #4569: `AbstractCubeMob.dealDamage` on a touching player emits
    /// `CubeHurtPlayer` without queueing `entity.slime.attack` in `ai_step`
    /// (the sound only follows a hit that `hurtServer` accepts).
    #[test]
    #[ignore = "daily"]
    fn a_cube_touching_a_player_defers_its_attack_sound_to_hurt_server() {
        use sunrise_core::geometry::Aabb;
        let mut events = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let mut w = w.clone();
            let at = Vec3::new(0.5, 64.0, 0.5);
            w.player = Some(crate::mobs::PlayerView {
                position: at,
                bounds: Aabb::new(
                    Vec3::new(at.x - 0.3, at.y, at.z - 0.3),
                    Vec3::new(at.x + 0.3, at.y + 1.8, at.z + 0.3),
                ),
                eye: [at.x, at.y + 1.62, at.z],
                alive: true,
                invulnerable: false,
                creative: false,
                sneaking: false,
                swimming: false,
                look: [0.0, 0.0, 1.0],
                main_hand: None,
                off_hand: None,
                head: None,
                chest: None,
                legs: None,
                feet: None,
                armor_cover: 0.0,
                invisible: false,
                spectator: false,
                gold_armor: false,
                hurt_by: None,
                last_hurt: None,
                velocity: Vec3::ZERO,
                yaw: 0.0,
                sprinting: false,
                riding: false,
                hero: false,
                effects: Vec::new(),
                uuid: [0; 4],
                remote: false,
                sleeping: false,
                sleep_timer: 0,
                passenger: false,
                riding_vehicle: None,
                vehicle: None,
            });
            let mut slime = TestMob::new(
                1,
                Arc::new(types.types["minecraft:slime"].clone()),
                Vec3::new(1.2, 64.0, 0.5),
                0.0,
            );
            set_size(&mut slime.mob, &mut slime.synced, 2);
            slime.base.flags.insert(BaseFlags::ON_GROUND);
            slime.extra.flag2 = true;
            ai_step(
                &mut slime.mob,
                &slime.base,
                slime.synced.read(),
                &w,
                &mut events,
            );
        });
        if !ran {
            return;
        }
        assert!(
            events.iter().any(|e| matches!(
                e,
                MobEvent::CubeHurtPlayer {
                    cube: 1,
                    amount,
                    ..
                } if (*amount - 2.0).abs() < f32::EPSILON
            )),
            "expected CubeHurtPlayer for size-2 slime, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::Sound("entity.slime.attack", ..))),
            "ai_step must not emit entity.slime.attack before hurtServer: {events:?}"
        );
    }
}

#[cfg(test)]
mod keep_jumping_tests {
    use super::*;
    use crate::mobs::TestMob;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;

    /// `CubeMobKeepOnJumpingGoal.canUse` is `!isPassenger()`: a cube riding
    /// a boat or another mob holds still, while one on its own keeps hopping.
    #[test]
    #[ignore = "daily"]
    fn a_cube_that_rides_something_does_not_keep_jumping() {
        let mut starts = None;
        let ran = with_test_world(&[], |w, types| {
            starts = Some([true, false].map(|passenger| {
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut m = TestMob::new(
                    1,
                    Arc::new(types.types["minecraft:slime"].clone()),
                    Vec3::ZERO,
                    0.0,
                );
                m.extra.passenger = passenger;
                m.ai.goals.add(5, CubeKeepJumping);
                let mut goals = std::mem::take(&mut m.ai.goals);
                let mut cx = Cx {
                    base: &mut m.base,
                    synced: &mut m.synced,
                    w,
                    level: &mut fixture.level(),
                    events: &mut events,
                };
                goals.tick(&mut m.mob, &mut cx);
                let running = goals.is_running("CubeKeepJumping");
                m.mob.ai.goals = goals;
                running
            }));
        });
        if !ran {
            return;
        }
        assert_eq!(
            starts,
            Some([false, true]),
            "a cube riding anything must not start CubeMobKeepOnJumpingGoal"
        );
    }

    /// `AbstractCubeMob.tick` is not gated by NoAI (only `serverAiStep` is):
    /// a standing NoAI cube still records `wasOnGround`.
    #[test]
    #[ignore = "daily"]
    fn a_no_ai_cube_updates_was_on_ground() {
        let mut result = None;
        let ran = with_test_world(&[], |w, types| {
            for name in ["minecraft:slime", "minecraft:magma_cube"] {
                let mut m = TestMob::new(
                    1,
                    Arc::new(types.types[name].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                m.synced.set_no_ai(true);
                m.base.flags.insert(BaseFlags::ON_GROUND);
                m.extra.flag2 = false;
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                m.tick(w, &mut lr.level(), &mut events);
                result = Some(m.extra.flag2);
                assert!(result.unwrap(), "{name}: wasOnGround stays false");
            }
        });
        if ran {
            assert_eq!(result, Some(true));
        }
    }
}

#[cfg(test)]
mod set_size_tests {
    use super::Species;
    use crate::{
        entity_nbt::mob_from_nbt,
        mobs::finalize::{Attr, base_value},
    };
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;

    /// #2675: `AbstractCubeMob.readAdditionalSaveData` passes `Size + 1`;
    /// the size, max health, speed and attack damage use it clamped to
    /// 1..=127, while `MagmaCube.setSize` sets the armor from it unclamped.
    #[test]
    fn magma_cube_load_uses_unclamped_size_for_armor() {
        let id = "minecraft:magma_cube";
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = id.into();
        ty.species = Species::MagmaCube;
        let types = [(id.into(), kind)].into();
        // (saved Size, clamped size, armor base, max health base, speed base)
        for (saved, clamped, armor, health, speed) in [
            (-1, 1, 0.0, 1.0, 0.3_f32),
            (-5, 1, -12.0, 1.0, 0.3),
            (199, 127, 600.0, 16_129.0, 12.9),
            // The first overflows Size + 1; the second only overflows the armor product.
            (i32::MAX, 1, -2_147_483_648.0, 1.0, 0.3),
            (715_827_882, 127, -2_147_483_647.0, 16_129.0, 12.9),
        ] {
            let tag = Tag::compound([("id", Tag::String(id.into())), ("Size", Tag::Int(saved))]);
            let (_, m, _) = mob_from_nbt(&tag, &types, 1, None).unwrap();
            assert_eq!(m.extra.size, clamped, "Size {saved}");
            assert_eq!(base_value(&m, Attr::Armor), armor, "Size {saved}");
            assert_eq!(base_value(&m, Attr::MaxHealth), health, "Size {saved}");
            assert_eq!(
                base_value(&m, Attr::MovementSpeed),
                f64::from(speed),
                "Size {saved}"
            );
            assert_eq!(
                base_value(&m, Attr::AttackDamage),
                f64::from(clamped),
                "Size {saved}"
            );
        }
    }
}

#[cfg(test)]
mod own_base_tests {
    use crate::mobs::{Mob, MobType};
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;
    use sunrise_world::{attribute_map::ValueKind, attributes::entity::Catalog};

    fn mob_seed(m: &Mob) -> Vec<Tag> {
        crate::entity_nbt::attribute_entries(m)
            .into_iter()
            .map(|(_, e)| e)
            .collect()
    }

    fn check_reads(m: &Mob, catalog: &Arc<Catalog>, tokens: &[&str], prefix: &str, case: &str) {
        for token in tokens {
            let mut parts = token.split(' ');
            assert_eq!(parts.next(), Some(prefix), "{case}: {token}");
            let attr = parts.next().unwrap();
            let actual = match (
                m.extra
                    .live
                    .read(catalog, &m.kind.id, attr, ValueKind::Computed, || {
                        mob_seed(m)
                    }),
                m.extra
                    .live
                    .read(catalog, &m.kind.id, attr, ValueKind::Base, || mob_seed(m)),
            ) {
                (Some(v), Some(b)) => {
                    format!("{prefix} {attr} {:x} {:x}", v.to_bits(), b.to_bits())
                }
                (None, None) => format!("{prefix} {attr} none"),
                other => panic!("{case} {attr}: inconsistent live read {other:?}"),
            };
            assert_eq!(actual, *token, "{case}");
        }
    }

    fn saved_tokens(tag: &Tag, prefix: &str) -> Vec<String> {
        let Some(Tag::List(list)) = tag.get("attributes") else {
            return Vec::new();
        };
        let mut rows: Vec<(String, String)> = list
            .iter()
            .map(|a| {
                let base = match a.get("base") {
                    Some(Tag::Double(b)) => format!("{b:x}"),
                    other => panic!("non-double base: {other:?}"),
                };
                let mut row = format!("base {base}");
                if let Some(Tag::List(mods)) = a.get("modifiers") {
                    for modifier in mods {
                        let id = crate::save::text(modifier.get("id")).unwrap();
                        let amount = match modifier.get("amount") {
                            Some(Tag::Double(b)) => format!("{b:x}"),
                            other => panic!("non-double modifier amount: {other:?}"),
                        };
                        let op = crate::save::text(modifier.get("operation")).unwrap();
                        let _ = write!(row, " mod {id} {amount} {op}");
                    }
                }
                (crate::save::text(a.get("id")).unwrap(), row)
            })
            .collect();
        rows.sort();
        rows.into_iter()
            .map(|(id, row)| format!("{prefix} {id} {row}"))
            .collect()
    }

    /// Replays the vanilla 26.3 cube load/save/reload cases `tools/test_mob_attribute_nbt_parity.py` records (#2676).
    #[test]
    #[ignore = "run by tools/test_mob_attribute_nbt_parity.py"]
    fn a_cube_keeps_the_bases_its_own_size_set() {
        let path = std::env::var("SUNRISE_MOB_ATTRIBUTE_NBT_WITNESS").expect(
            "run through tools/test_mob_attribute_nbt_parity.py, which records the witness",
        );
        let witness = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "cannot read {path} (run through tools/test_mob_attribute_nbt_parity.py, which records the witness): {e}"
            )
        });
        let ran = crate::mobs::world::with_test_world(&[], |w, types| {
            let types: HashMap<String, Arc<MobType>> = types
                .types
                .iter()
                .map(|(id, kind)| (id.clone(), Arc::new(kind.clone())))
                .collect();
            let mut checked = 0usize;
            for line in witness.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let cols: Vec<&str> = line.split('\t').collect();
                let (name, entity, snbt) = (cols[0], cols[1], cols[2]);
                if !matches!(entity, "minecraft:slime" | "minecraft:magma_cube") {
                    continue;
                }
                let mut expected_reads = Vec::new();
                let mut expected_saved = Vec::new();
                let mut expected_reload_reads = Vec::new();
                let mut expected_reload_saved = Vec::new();
                for token in &cols[3..] {
                    if token.starts_with("read ") {
                        expected_reads.push(*token);
                    } else if token.starts_with("saved ") {
                        expected_saved.push(*token);
                    } else if token.starts_with("reload_read ") {
                        expected_reload_reads.push(*token);
                    } else if token.starts_with("reload_saved ") {
                        expected_reload_saved.push(*token);
                    } else {
                        panic!("{name}: unexpected witness token: {token}");
                    }
                }
                let tag = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
                let (base, m, synced) =
                    crate::entity_nbt::mob_from_nbt(&tag, &types, 1, None).unwrap();
                check_reads(&m, w.attributes, &expected_reads, "read", name);
                let saved = crate::entity_nbt::mob_to_nbt(
                    &m,
                    &base,
                    synced.read(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(saved_tokens(&saved, "saved"), expected_saved, "{name}");
                assert!(
                    !expected_reload_reads.is_empty() && !expected_reload_saved.is_empty(),
                    "{name}: missing reload witness"
                );
                let (again_base, again, again_synced) =
                    crate::entity_nbt::mob_from_nbt(&saved, &types, 1, None).unwrap();
                check_reads(
                    &again,
                    w.attributes,
                    &expected_reload_reads,
                    "reload_read",
                    name,
                );
                let resaved = crate::entity_nbt::mob_to_nbt(
                    &again,
                    &again_base,
                    again_synced.read(),
                    None,
                    None,
                    |_| None,
                    &Default::default(),
                );
                assert_eq!(
                    saved_tokens(&resaved, "reload_saved"),
                    expected_reload_saved,
                    "{name} reloaded"
                );
                checked += 1;
            }
            assert!(checked > 0, "no cube cases in 26.3 witness");
        });
        assert!(ran, "vanilla data is missing");
    }
}
