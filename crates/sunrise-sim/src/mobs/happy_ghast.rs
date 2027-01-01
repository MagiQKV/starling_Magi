//! Happy ghasts and ghastlings (`HappyGhast`, `HappyGhastAi`): the adult
//! floats about following torchlight of snowballs and harnesses, the
//! ghastling follows players and adults, a harnessed adult can be ridden and
//! flown, healing is slow (fast in the rain) and `HappyGhastModel`.
use super::{
    Mob, MobEvent, MobSyncedWork, MobWorld,
    anim::{Poses, State},
    control::{LookKind, MoveKind, Operation},
    goals::{Cx, Float, Goal, LOOK, MOVE, goal_clone},
    nav::NavKind,
};
use crate::store::{
    base::{BaseFlags, EntityBase},
    entity_store::SyncBits,
};
use sunrise_core::{
    geometry::{
        Aabb, Vec3,
        trig::{DEG_TO_RAD, Mth},
    },
    random::RandomSource,
};

const HARNESSES: &str = "minecraft:harnesses";

// Happy ghast state: `head` the harness, `scratch[0]` 1 once set up as a
// baby, 2 as an adult and 3 awaiting the grown-up brain callback,
// `ai.home` the restriction, `counter`
// the end tick of the follow-an-adult range pick.
// `scratch[1]` is `leashHolderTime` on the server and `IS_LEASH_HOLDER` (1 or 0) on a client.

/// The pose the position-sync packet's `of(this)` reads at a positive still-timeout edge, kept in `extra.still_edge` until the trackers get it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StillEdgePose {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}
/// `HappyGhast.notifyLeashHolder` for a leashed mob that supports a quad lead.
pub fn notify_leash_holder(m: &mut Mob) {
    if m.species() == super::Species::HappyGhast {
        m.extra.scratch[1] = 5;
    }
}
/// `HappyGhast.isLeashHolder`: `IS_LEASH_HOLDER`, true while a quad-leashed
/// mob hangs on it (and four ticks after).
pub fn is_leash_holder(m: &Mob) -> bool {
    m.extra.scratch[1] > 0
}
/// `createAttributes`' default `Attributes.FLYING_SPEED`, and the speed `travel` uses at it
/// (`* 5 / 3`). A mob reads its own value through [`flying_speed`].
pub const FLYING_SPEED: f64 = 0.05;
pub const AIR_SPEED: f32 = 0.05 * 5.0 / 3.0;

/// `getAttributeValue(FLYING_SPEED)`: the base and its modifiers (`/attribute`).
pub fn flying_speed(m: &Mob) -> f64 {
    super::finalize::value(m, super::finalize::Attr::FlyingSpeed)
}
/// `HappyGhast.travel`: `(float) getAttributeValue(FLYING_SPEED) * 5.0F / 3.0F`, in the
/// air, in water and in lava.
pub fn travel_speed(m: &Mob) -> f32 {
    flying_speed(m) as f32 * 5.0 / 3.0
}

pub fn register(m: &mut Mob) {
    // No world at construction, and no ghastling to grow out of yet: the
    // age crossing — the only grown_up — happens where the world is.
    setup(m, m.is_baby(), None);
}
/// `adultGhastSetup` and `babyGhastSetup`: the ghastling flies with a
/// `FlyingMoveControl` and has no goals (its brain drives it); the adult
/// floats with `GhastMoveControl` and three goals, its brain stopped.
fn setup(
    m: &mut Mob,
    baby: bool,
    world: Option<(&mut EntityBase, super::MobSyncedRef<'_>, &MobWorld<'_>)>,
) {
    let was = m.extra.scratch[0];
    let w = world.as_ref().map(|(_, _, w)| *w);
    // Feeding crosses the age boundary without a world. Clear vanilla state
    // immediately, but leave setup pending until behavior stop callbacks can run.
    let pending = matches!(was, 1 | 3) && !baby && w.is_none();
    m.extra.scratch[0] = if baby {
        1
    } else if pending {
        3
    } else {
        2
    };
    if pending {
        if let Some(b) = m.extra.animal_brain.as_deref_mut() {
            b.mem = super::animal_brain::Memories::default();
        }
        m.nav_stop();
    }
    m.ai.goals.clear();
    m.ai.nav.stop();
    // A new move and look control (nothing wanted) and navigation.
    m.ai.mov.operation = Operation::Wait;
    m.ai.mov.wanted = [0.0; 3];
    m.ai.mov.speed_modifier = 0.0;
    m.ai.look.wanted = [0.0; 3];
    m.ai.look.cooldown = 0;
    m.extra.counter2 = 0;
    // The new navigation's PathNavigation constructor.
    m.ai.nav.required_path_length = 16.0;
    m.ai.nav.max_visited_nodes =
        (super::finalize::base_value(m, super::finalize::Attr::FollowRange) * 16.0).floor() as i32;
    if baby {
        m.ai.look.kind = LookKind::Default;
        m.ai.mov.kind = MoveKind::Flying {
            max_turn: 180.0,
            hovers: true,
        };
        // BabyFlyingPathNavigation.
        m.ai.nav.kind = NavKind::Flying;
        m.ai.nav.can_float = true;
        m.set_required_path_length(48.0);
        return;
    }
    if matches!(was, 1 | 3)
        && let Some((base, synced, w)) = world
    {
        super::animal_brain::grown_up(m, base, synced, w);
    }
    m.ai.mov.kind = MoveKind::Custom;
    m.ai.nav.kind = NavKind::Ground;
    m.ai.look.kind = LookKind::HappyGhast;
    let g = &mut m.ai.goals;
    g.add(3, HappyGhastFloat);
    g.add(4, GhastTempt::default());
    g.add(5, FloatAround { blocks: 16 });
}
pub fn wearing_harness(m: &Mob) -> bool {
    m.extra.body_id().is_some()
}
/// `getControllingPassenger`: a player on a harnessed adult.
pub fn controlled(m: &Mob) -> bool {
    m.rider.is_some() && harnessed_adult(m)
}
/// A harnessed adult, whether or not a rider is on it yet.
pub fn harnessed_adult(m: &Mob) -> bool {
    wearing_harness(m) && !m.is_baby()
}
/// `getHappyGhastRestrictionRadius`.
fn restriction_radius(m: &Mob) -> i32 {
    if !m.is_baby() && m.extra.body_id().is_none() {
        64
    } else {
        32
    }
}
/// `Mob.isWithinHome` for the ghast's restriction.
fn within_home(m: &Mob, p: Vec3) -> bool {
    let Some((h, r)) = m.ai.home else {
        return true;
    };
    let r = f64::from(r);
    let (dx, dy, dz) = (
        f64::from(h[0]) + 0.5 - p.x,
        f64::from(h[1]) + 0.5 - p.y,
        f64::from(h[2]) + 0.5 - p.z,
    );
    dx * dx + dy * dy + dz * dz < r * r
}
/// `isOnStillTimeout`: a player standing on it (or just off it) holds it
/// still (`serverStillTimeout`, kept in `counter`).
pub fn on_still_timeout(m: &Mob) -> bool {
    !m.is_baby() && m.extra.counter > 0
}
/// `Mob.stopInPlace`.
fn stop_in_place(m: &mut Mob, base: &mut EntityBase) {
    m.ai.nav.stop();
    m.ai.xxa = 0.0;
    m.ai.yya = 0.0;
    m.ai.zza = 0.0;
    m.ai.speed = 0.0;
    base.velocity = Vec3::ZERO;
}
/// `Ghast.GhastMoveControl(careful)`: held still on a still timeout, else
/// a push toward the wanted point every 2 to 6 ticks while the way there
/// is clear.
pub fn move_control(m: &mut Mob, base: &mut EntityBase, w: &MobWorld) {
    if on_still_timeout(m) {
        m.ai.mov.operation = Operation::Wait;
        stop_in_place(m, base);
    }
    if m.ai.mov.operation != Operation::MoveTo {
        return;
    }
    // floatDuration-- <= 0
    let duration = m.extra.counter2;
    m.extra.counter2 -= 1;
    if duration > 0 {
        return;
    }
    m.extra.counter2 += m.random.next_int_bound(5).unwrap_or(0) + 2;
    let [wx, wy, wz] = m.ai.mov.wanted;
    let at = base.position();
    let travel = Vec3::new(wx - at.x, wy - at.y, wz - at.z);
    if can_reach(m, base, w, travel) {
        // travel.normalize().scale(getAttributeValue(FLYING_SPEED) * 5 / 3)
        let len = (travel.x * travel.x + travel.y * travel.y + travel.z * travel.z).sqrt();
        let unit = if len < f64::from(1.0e-5_f32) {
            Vec3::ZERO
        } else {
            Vec3::new(travel.x / len, travel.y / len, travel.z / len)
        };
        let speed = flying_speed(m) * 5.0 / 3.0;
        base.velocity =
            base.velocity
                .add_vector(Vec3::new(unit.x * speed, unit.y * speed, unit.z * speed));
    } else {
        m.ai.mov.operation = Operation::Wait;
    }
}
/// `EntityDimensions.makeBoundingBox` at another position.
fn bounds_at(m: &Mob, p: Vec3) -> Aabb {
    let half = f64::from(m.width()) / 2.0;
    let h = f64::from(m.height());
    Aabb::new(
        Vec3::new(p.x - half, p.y, p.z - half),
        Vec3::new(p.x + half, p.y + h, p.z + half),
    )
}
/// `GhastMoveControl.canReach`: every block around the destination box can
/// be crossed, and so can every block the box sweeps through on the way.
fn can_reach(m: &Mob, base: &EntityBase, w: &MobWorld, travel: Vec3) -> bool {
    let aabb = m.bounds(base);
    let dest = aabb.move_by(travel);
    let around = dest.inflate(Vec3::new(1.0, 1.0, 1.0));
    let (lo, hi) = (around.min_position(), around.max_position());
    for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
        for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
            for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                if !traversal_possible(m, w, None, [x, y, z], false, false) {
                    return false;
                }
            }
        }
    }
    let (water, lava) = (
        base.flags.contains(BaseFlags::IN_WATER),
        base.flags.contains(BaseFlags::IN_LAVA),
    );
    let start = base.position();
    let end = start.add_vector(travel);
    sunrise_core::geometry::sweep_intersected_blocks(start, end, dest, 1 << 22, |p, _| {
        let at = [p.x, p.y, p.z];
        let unit = Aabb::new(
            Vec3::new(f64::from(at[0]), f64::from(at[1]), f64::from(at[2])),
            Vec3::new(
                f64::from(at[0]) + 1.0,
                f64::from(at[1]) + 1.0,
                f64::from(at[2]) + 1.0,
            ),
        );
        aabb.intersects(unit) || traversal_possible(m, w, Some((start, end)), at, water, lava)
    })
    .unwrap_or(false)
}
/// `GhastMoveControl.blockTraversalPossible` for a careful ghast: air, or no
/// collision (along the way when `along` is given), never a
/// `#happy_ghast_avoids` block, and a fluid only where the ghast already is.
fn traversal_possible(
    m: &Mob,
    w: &MobWorld,
    along: Option<(Vec3, Vec3)>,
    p: [i32; 3],
    through_water: bool,
    through_lava: bool,
) -> bool {
    let state = w.world.block(p[0], p[1], p[2]);
    if w.facts.is_air(state) {
        return true;
    }
    let boxes = w.block_collision_boxes(p[0], p[1], p[2]);
    let no_collisions = match along {
        Some((from, to)) => !bounds_at(m, from).collided_along_vector(to.subtract(from), &boxes),
        None => boxes.is_empty(),
    };
    if w.has_tag(
        "minecraft:happy_ghast_avoids",
        w.block_name(p[0], p[1], p[2]),
    ) {
        return false;
    }
    let (fluid, height) = w.fluid_height(p[0], p[1], p[2]);
    if fluid != crate::blocks::Fluid::None {
        let collided = match along {
            None => true,
            // collidedWithFluid: the fluid's own height.
            Some((from, to)) => {
                let fluid_box = Aabb::new(
                    Vec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])),
                    Vec3::new(
                        f64::from(p[0]) + 1.0,
                        f64::from(p[1]) + height,
                        f64::from(p[2]) + 1.0,
                    ),
                );
                bounds_at(m, from).collided_along_vector(to.subtract(from), &[fluid_box])
            }
        };
        if collided {
            return match fluid {
                crate::blocks::Fluid::Water => through_water,
                _ => through_lava,
            };
        }
    }
    no_collisions
}
/// `HappyGhast.HappyGhastLookControl`: square to the world on a still
/// timeout, face what it looks at, else face its motion
/// (`Ghast.faceMovementDirection`).
pub fn look_control(m: &mut Mob, base: &mut EntityBase) {
    use sunrise_core::geometry::trig;
    let to_deg = 180.0_f32 / std::f32::consts::PI;
    if on_still_timeout(m) {
        // Mth.wrapDegrees90
        let mut close = base.yaw % 90.0;
        if close >= 45.0 {
            close -= 90.0;
        }
        if close < -45.0 {
            close += 90.0;
        }
        base.yaw -= close;
        m.head_yaw = base.yaw;
    } else if m.ai.look.cooldown > 0 {
        m.ai.look.cooldown -= 1;
        let [wx, _, wz] = m.ai.look.wanted;
        let at = base.position();
        base.yaw = -(trig::atan2(wx - at.x, wz - at.z) as f32) * to_deg;
        m.body_yaw = base.yaw;
        m.head_yaw = m.body_yaw;
    } else if m.ai.target.is_none() {
        let v = base.velocity;
        base.yaw = -(trig::atan2(v.x, v.z) as f32) * to_deg;
        m.body_yaw = base.yaw;
    }
}
/// `HappyGhast.setServerStillTimeout`, the one writer of the still timeout: its positive edge captures `base`'s pose for [`take_still_edge`] before the timeout changes.
pub fn set_still_timeout(m: &mut Mob, base: &EntityBase, synced: &mut MobSyncedWork, timeout: i32) {
    let was_still = on_still_timeout(m);
    if m.extra.counter <= 0 && timeout > 0 {
        m.extra.still_edge = Some(Box::new(StillEdgePose {
            position: base.position().components(),
            yaw: base.yaw,
            pitch: base.pitch,
            on_ground: base.flags.contains(BaseFlags::ON_GROUND),
        }));
    }
    m.extra.counter = timeout;
    if on_still_timeout(m) != was_still {
        synced.request_sync(SyncBits::NEEDS);
    }
}
/// Takes the pose a positive still-timeout edge captured: its `ClientboundEntityPositionSyncPacket` is still owed to the trackers.
pub fn take_still_edge(m: &mut Mob) -> Option<StillEdgePose> {
    if m.species() != super::Species::HappyGhast {
        return None;
    }
    m.extra.still_edge.take().map(|pose| *pose)
}
/// `HappyGhast.tick`'s still timeout: it runs out (after the first three
/// seconds) unless a player stands on top (`scanPlayerAboveGhast`).
pub fn still_tick(m: &mut Mob, base: &EntityBase, synced: &mut MobSyncedWork, w: &MobWorld) {
    if m.is_baby() {
        set_still_timeout(m, base, synced, 0);
        return;
    }
    if m.extra.counter > 0 && base.tick_count > 60 {
        set_still_timeout(m, base, synced, m.extra.counter - 1);
    }
    if player_above(m, base, w) {
        set_still_timeout(m, base, synced, 10);
    }
}
/// `scanPlayerAboveGhast`: a player (not one riding a happy ghast) within
/// a block around the top, up to half the ghast's height above it.
pub fn player_above(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    let Some(p) = w.selected_player().filter(|p| !p.spectator) else {
        return false;
    };
    if m.rider.is_some() {
        return false;
    }
    let b = m.bounds(base);
    let (lo, hi) = (b.min_position(), b.max_position());
    let area = Aabb::new(
        Vec3::new(lo.x - 1.0, hi.y - f64::from(1.0e-5_f32), lo.z - 1.0),
        Vec3::new(hi.x + 1.0, hi.y + (hi.y - lo.y) / 2.0, hi.z + 1.0),
    );
    area.contains(p.position)
}
/// `HappyGhastFloatGoal`: a `FloatGoal` off a still timeout.
#[derive(Clone, Debug)]
struct HappyGhastFloat;
impl Goal for HappyGhastFloat {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "HappyGhastFloatGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        Float.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !on_still_timeout(m) && Float.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `HappyGhastFloatGoal` inherits `Goal.canContinueToUse`, which asks
        // the overridden `canUse`: the still timeout applies mid-float too.
        self.can_use(m, cx)
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        Float.tick(m, cx)
    }
}
/// `TemptGoal.ForNonPathfinders`: drift toward a player holding food, or
/// food and harnesses for a bare adult.
#[derive(Clone, Debug, Default)]
struct GhastTempt {
    calm_down: i32,
}
impl GhastTempt {
    fn wants(m: &Mob, w: &MobWorld, item: &Option<std::sync::Arc<str>>) -> bool {
        let Some(i) = item else { return false };
        let harness = !wearing_harness(m)
            && !m.is_baby()
            && w.items.is_some_and(|items| {
                items
                    .item_tags
                    .get(HARNESSES)
                    .is_some_and(|t| t.contains(&**i))
            });
        harness || m.kind.food.iter().any(|f| f.as_str() == &**i)
    }
}
impl Goal for GhastTempt {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "ForNonPathfinders"
    }
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if self.calm_down > 0 {
            self.calm_down -= 1;
            return false;
        }
        let Some(p) = cx.w.selected_player() else {
            return false;
        };
        // getNearestPlayer(TargetingConditions.forNonCombat()
        // .ignoreLineOfSight().range(TEMPT_RANGE 16)): creative players too.
        // The selector (the held items) comes before the range in
        // `TargetingConditions.test`, and the range asks the visibility.
        if !p.alive
            || p.spectator
            || !(Self::wants(m, cx.w, &p.main_hand) || Self::wants(m, cx.w, &p.off_hand))
        {
            return false;
        }
        let visibility =
            cx.w.player_visibility(p, cx.base.id.get(), p.visibility_percent(m.species()));
        let range = (16.0_f64 * visibility).max(2.0);
        m.distance_sqr(cx.base, p.position) <= range * range
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        // stopNavigation: setWait; calmDown = reducedTickDelay(100).
        m.ai.mov.operation = Operation::Wait;
        self.calm_down = super::goals::reduced(100);
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = cx.w.selected_player().cloned() else {
            return;
        };
        m.look_at(p.eye);
        // stopDistance 7.
        if m.distance_sqr(cx.base, p.position) < 49.0 {
            m.ai.mov.operation = Operation::Wait;
        } else {
            let f = m.random.next_double();
            let c = cx.base.position();
            let at = [
                (p.eye[0] - c.x) * f + c.x,
                (p.eye[1] - c.y) * f + c.y,
                (p.eye[2] - c.z) * f + c.z,
            ];
            m.ai.mov.set_wanted(at[0], at[1], at[2], 1.0);
        }
    }
}
/// `Ghast.RandomFloatAroundGoal` with a restriction and a wish for open
/// air next to something solid.
#[derive(Clone, Debug)]
struct FloatAround {
    blocks: i32,
}
impl FloatAround {
    fn good(&self, w: &MobWorld, p: Vec3) -> bool {
        if self.blocks <= 0 {
            return true;
        }
        let at = [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32];
        if !w.facts.is_air(w.world.block(at[0], at[1], at[2])) {
            return false;
        }
        for d in [
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ] {
            for i in 1..self.blocks {
                if !w.facts.is_air(w.world.block(
                    at[0] + d[0] * i,
                    at[1] + d[1] * i,
                    at[2] + d[2] * i,
                )) {
                    return true;
                }
            }
        }
        false
    }
}
impl Goal for FloatAround {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "RandomFloatAroundGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.ai.mov.has_wanted() {
            return true;
        }
        let [x, y, z] = m.ai.mov.wanted;
        let at = cx.base.position();
        let d = (x - at.x).powi(2) + (y - at.y).powi(2) + (z - at.z).powi(2);
        !(1.0..=3600.0).contains(&d)
    }
    #[inline]
    fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        false
    }
    /// `getSuitableFlyToPosition`: the first of 64 random points within 16
    /// blocks (and home) that is good; failing that, the last point, kept
    /// below the motion-blocking surface.
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let c = cx.base.position();
        let choose = |m: &mut Mob| {
            let r = &mut m.random;
            Vec3::new(
                c.x + f64::from((r.next_float() * 2.0 - 1.0) * 16.0),
                c.y + f64::from((r.next_float() * 2.0 - 1.0) * 16.0),
                c.z + f64::from((r.next_float() * 2.0 - 1.0) * 16.0),
            )
        };
        let mut result: Option<Vec3> = None;
        for _ in 0..64 {
            let t = choose(m);
            result = within_home(m, t).then_some(t);
            if let Some(t) = result
                && self.good(cx.w, t)
            {
                m.ai.mov.set_wanted(t.x, t.y, t.z, 1.0);
                return;
            }
        }
        let mut t = result.unwrap_or_else(|| choose(m));
        let top =
            cx.w.motion_blocking_height(t.x.floor() as i32, t.z.floor() as i32);
        if top < t.y.floor() as i32 && top > cx.w.world.bottom_y() {
            t.y = cx.base.position().y - (cx.base.position().y - t.y).abs();
        }
        m.ai.mov.set_wanted(t.x, t.y, t.z, 1.0);
    }
}
/// What a rider asks (`getRiddenInput`, `tickRidden`).
pub fn ridden(m: &mut Mob, base: &mut EntityBase) {
    let Some(r) = m.rider else { return };
    // tickRidden: turn 8% of the way toward the rider's yaw; pitch half of theirs.
    let diff = super::living::wrap(r.yaw - base.yaw);
    base.yaw += diff * 0.08;
    base.pitch = r.pitch * 0.5;
    m.body_yaw = base.yaw;
    m.head_yaw = base.yaw;
    m.ai.nav.stop();
    let (mut forward, mut up) = (0.0, 0.0);
    if r.forward != 0.0 {
        let mut f = (r.pitch * DEG_TO_RAD).mcos();
        let mut u = -(r.pitch * DEG_TO_RAD).msin();
        if r.forward < 0.0 {
            f *= -0.5;
            u *= -0.5;
        }
        forward = f;
        up = u;
    }
    if r.jumping {
        up += 0.5;
    }
    let scale = 3.9 * flying_speed(m) as f32;
    m.ai.xxa = r.strafe * scale;
    m.ai.yya = up * scale;
    m.ai.zza = forward * scale;
    m.ai.mov.operation = Operation::Wait;
}
/// The adult or ghastling setup for its age (`ageBoundaryReached`).
pub fn ensure_setup(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: super::MobSyncedRef<'_>,
    w: Option<&MobWorld<'_>>,
) {
    let baby = m.is_baby();
    if m.extra.scratch[0] != if baby { 1 } else { 2 } {
        setup(m, baby, w.map(|w| (base, synced, w)));
    }
}
/// `HappyGhast.aiStep`, `tick` and `checkRestriction`: the adult/baby
/// setup at the age boundary, the home, face-the-motion and slow healing.
pub fn ai_step(m: &mut Mob, base: &mut EntityBase, synced: &mut MobSyncedWork, w: &MobWorld) {
    ensure_setup(m, base, synced.read(), Some(w));
    // HappyGhast.tick: `leashHolderTime` runs down (the synced flag follows it).
    if m.extra.scratch[1] > 0 {
        m.extra.scratch[1] -= 1;
    }
    // checkRestriction.
    if m.extra.leash.is_none() && m.rider.is_none() {
        let radius = restriction_radius(m);
        let here = [
            base.position().x.floor() as i32,
            base.position().y.floor() as i32,
            base.position().z.floor() as i32,
        ];
        // !hasHome || !home.closerThan(blockPosition, radius + 16) || radius changed
        let stale = match m.ai.home {
            Some((h, r)) => {
                (h[0] - here[0]).pow(2) + (h[1] - here[1]).pow(2) + (h[2] - here[2]).pow(2)
                    >= (radius + 16).pow(2)
                    || radius != r
            }
            None => true,
        };
        if stale {
            m.ai.home = Some((here, radius));
        }
    }
    // continuousHeal: a point every 30 seconds, every second in the clouds
    // (`isInClouds`) or in rain or snow (`Level.precipitationAt`).
    if synced.alive() && m.death_time == 0 && synced.health() < m.attrs.max_health {
        let (x, y, z) = (
            base.position().x.floor() as i32,
            base.position().y.floor() as i32,
            base.position().z.floor() as i32,
        );
        let wet = w.in_clouds(base.position().y, f64::from(m.height()))
            || w.precipitation_at(x, y, z).is_some();
        let interval = if wet { 20 } else { 600 };
        if base.tick_count.is_multiple_of(interval) {
            m.heal(base, synced, w.loop_context, &|| w.side.hit_reads(), 1.0);
        }
    }
    still_tick(m, base, synced, w);
}
/// Sounds: the ghastling has its own.
pub fn sounds(m: &Mob) -> [&'static str; 3] {
    if m.is_baby() {
        [
            "entity.ghastling.ambient",
            "entity.ghastling.hurt",
            "entity.ghastling.death",
        ]
    } else {
        [
            "entity.happy_ghast.ambient",
            "entity.happy_ghast.hurt",
            "entity.happy_ghast.death",
        ]
    }
}
/// `getSoundVolume`: 4 for adults, 1 for ghastlings.
pub fn volume(m: &Mob) -> f32 {
    if m.is_baby() { 1.0 } else { 4.0 }
}
/// `HappyGhastModel.setupAnim`: the tentacles, and the body squeezed under a harness.
pub fn anim(m: &Mob, s: &State, p: &mut Poses) {
    // HappyGhastHarnessModel.setupAnim: the goggles down while ridden
    // (vanilla's literal -0.7854, not -PI/4).
    #[allow(clippy::approx_constant)]
    if p.has("goggles") {
        let g = p.get("goggles");
        if m.rider.is_some() {
            g[3] = 0.0;
            g[1] = 14.0;
        } else {
            g[3] = -0.7854;
            g[1] = 9.0;
        }
    }
    if wearing_harness(m) {
        let b = p.get("body");
        b[6] = 0.9375;
        b[7] = 0.9375;
        b[8] = 0.9375;
    }
    super::nether::ghast_anim(s, p);
}
/// Events for the player getting on or off.
pub fn goggles(down: bool, m: &Mob, base: &EntityBase) -> MobEvent {
    MobEvent::Sound(
        if down {
            "entity.happy_ghast.harness_goggles_down"
        } else {
            "entity.happy_ghast.harness_goggles_up"
        },
        m.center(base).components(),
        1.0,
        1.0,
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn travel_speed_is_five_thirds_of_the_flying_speed() {
        assert!((f64::from(AIR_SPEED) - FLYING_SPEED * 5.0 / 3.0).abs() < 1e-7);
    }

    /// `HappyGhast.getRiddenInput` scales by `3.9F * getAttributeValue(FLYING_SPEED)` and
    /// `travel` flies at `(float) getAttributeValue(FLYING_SPEED) * 5.0F / 3.0F`, so
    /// `/attribute ... minecraft:flying_speed base set` changes both; the default is 0.05.
    #[test]
    fn a_happy_ghast_rides_and_flies_at_its_flying_speed_attribute() {
        use crate::mobs::{Species, finalize};
        let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
        t.species = Species::HappyGhast;
        // `createAttributes`' value, as the registry's table carries it.
        t.attributes = std::sync::Arc::new(
            [("minecraft:flying_speed".to_owned(), 0.05)]
                .into_iter()
                .collect(),
        );
        let mut m = crate::mobs::TestMob::new(
            1,
            std::sync::Arc::new(t),
            sunrise_core::geometry::Vec3::ZERO,
            0.0,
        );
        m.rider = Some(crate::mobs::equine::Rider {
            forward: 1.0,
            ..Default::default()
        });

        ridden(&mut m.mob, &mut m.base);
        assert_eq!(m.ai.zza, 3.9 * 0.05_f32);
        assert_eq!(travel_speed(&m), 0.05_f32 * 5.0 / 3.0);
        assert_eq!(travel_speed(&m), AIR_SPEED);

        finalize::set_base(&mut m, finalize::Attr::FlyingSpeed, 0.17);

        ridden(&mut m.mob, &mut m.base);
        assert_eq!(m.ai.zza, 3.9 * 0.17_f32);
        assert_eq!(travel_speed(&m), 0.17_f32 * 5.0 / 3.0);
        assert_eq!(flying_speed(&m), 0.17);
    }

    /// `HappyGhast.ageBoundaryReached` runs the setup at the age crossing, not
    /// at the next tick: `DriedGhastBlock.spawnGhastling` makes its ghastling a
    /// baby before `addFreshEntity`, and `AgeableMob.setAge` calls
    /// `ageBoundaryReached` there. Without it the hatched ghastling joins the
    /// level with the adult's three goals, its ground navigation and its brain
    /// stopped, and only its first `aiStep` (`ensure_setup`) fixes that.
    #[test]
    fn a_hatched_ghastling_is_set_up_as_one_at_the_age_crossing() {
        use crate::mobs::Species;
        let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
        t.species = Species::HappyGhast;
        let mut m = crate::mobs::TestMob::new(
            1,
            std::sync::Arc::new(t),
            sunrise_core::geometry::Vec3::ZERO,
            0.0,
        );
        // `Mob::new` registers the adult's goals (HappyGhastFloat, its tempt
        // goal and FloatAround) for the age-zero ghast it makes.
        assert_eq!(m.extra.scratch[0], 2, "an adult's setup at construction");
        assert!(m.ai.goals.has("HappyGhastFloatGoal"));

        crate::mobs::finalize::set_age(&mut m.mob, &mut m.base, &mut m.synced, -24000, None);

        assert!(m.is_baby());
        assert_eq!(m.extra.scratch[0], 1, "babyGhastSetup ran");
        assert!(
            !m.ai.goals.has("HappyGhastFloatGoal")
                && !m.ai.goals.has("RandomFloatAroundGoal")
                && !m.ai.goals.has("ForNonPathfinders"),
            "a ghastling has no goals: its brain drives it"
        );
        assert_eq!(m.ai.nav.kind, crate::mobs::nav::NavKind::Flying);
        assert!(m.ai.nav.can_float);
        crate::mobs::animal_brain::init(&mut m, 0);
        crate::mobs::mod_behaviors::set_walk_target(&mut m, [5, 65, 5], 1.0, 0);
        assert!(
            crate::mobs::animal_brain::mem_ref(&m)
                .unwrap()
                .walk_target
                .present()
        );
        crate::mobs::ai::age_up(&mut m.mob, &mut m.base, &mut m.synced, 1200, true);
        assert!(!m.is_baby());
        assert!(
            !crate::mobs::animal_brain::mem_ref(&m)
                .unwrap()
                .walk_target
                .present(),
            "adultGhastSetup must clear brain memories even on feeding"
        );
    }
}

#[cfg(test)]
mod still_float_tests {
    use super::*;
    use crate::mobs::{Species, world::with_test_world};

    /// `HappyGhastFloatGoal` inherits `Goal.canContinueToUse` (`canUse`), so
    /// the still-timeout guard is re-checked on a running float goal too: a
    /// ghast a player stands on stops floating instead of hopping in water.
    #[test]
    #[ignore = "daily"]
    fn a_happy_ghast_on_a_still_timeout_stops_floating() {
        let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
        t.species = Species::HappyGhast;
        let mut m = crate::mobs::TestMob::new(
            1,
            std::sync::Arc::new(t),
            sunrise_core::geometry::Vec3::ZERO,
            0.0,
        );
        m.fluids.water = 1.0;
        let mut stopped = None;
        let ran = with_test_world(&[], |w, _| {
            let mut fixture = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let crate::mobs::TestMob {
                mob, base, synced, ..
            } = &mut m;
            let mut cx = Cx {
                base,
                synced,
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut mob.ai.goals);
            goals.tick(mob, &mut cx);
            assert!(
                goals.is_running("HappyGhastFloatGoal"),
                "an unburdened happy ghast in deep water floats"
            );
            // `isOnStillTimeout`: an adult with serverStillTimeout > 0.
            mob.extra.counter = 1;
            goals.tick(mob, &mut cx);
            stopped = Some(!goals.is_running("HappyGhastFloatGoal"));
            mob.ai.goals = goals;
        });
        if !ran {
            return;
        }
        assert_eq!(
            stopped,
            Some(true),
            "a happy ghast on a still timeout must stop floating"
        );
    }
}

#[cfg(test)]
mod cloud_heal_tests {
    use super::*;
    use crate::mobs::world::{with_built_test_world, with_test_world};
    use sunrise_world::dimension_type::DimensionFacts;

    /// `HappyGhast.continuousHeal`'s subject: the data's adult happy ghast (a
    /// four-block box, 20 health) hurt down to 4, standing at `y`.
    fn hurt_ghast(types: &crate::mobs::MobTypes, y: f64) -> crate::mobs::TestMob {
        let kind = std::sync::Arc::new(types.types["minecraft:happy_ghast"].clone());
        let mut m = crate::mobs::TestMob::new(1, kind, Vec3::new(0.5, y, 0.5), 0.0);
        m.synced.set_health(4.0);
        m
    }

    /// The health after one `aiStep` on tick `tick`.
    fn health_after(m: &mut crate::mobs::TestMob, w: &MobWorld, tick: u32) -> f32 {
        m.base.tick_count = tick;
        ai_step(&mut m.mob, &mut m.base, &mut m.synced, w);
        m.synced.health()
    }

    /// The overworld with its clouds at 120, their colour as opaque as `alpha`
    /// makes it (0 is a dimension without clouds).
    fn cloudy(alpha: f32) -> &'static DimensionFacts {
        let mut d = DimensionFacts::overworld().clone();
        d.cloud_height = 120.0;
        d.cloud_color_alpha = alpha;
        Box::leak(Box::new(d))
    }

    /// `Entity.isInClouds` is half of `isFastHealing`: a hurt ghast whose box
    /// reaches the cloud band heals on tick 20, one just below it on tick 600.
    #[test]
    #[ignore = "daily"]
    fn a_happy_ghast_in_the_clouds_heals_every_second() {
        let dim = cloudy(0.8);
        let mut seen = None;
        let ran = with_test_world(&[], |w, types| {
            let mut w = MobWorld::clone(w);
            w.dimension_type = dim;
            let mut above = hurt_ghast(types, 120.0);
            let mut below = hurt_ghast(types, 115.0);
            seen = Some((
                health_after(&mut above, &w, 20),
                health_after(&mut below, &w, 20),
                health_after(&mut below, &w, 600),
            ));
        });
        if !ran {
            return;
        }
        assert_eq!(
            seen,
            Some((5.0, 4.0, 5.0)),
            "in the clouds heals on tick 20; below them only on tick 600"
        );
    }

    /// The band runs from `visual/cloud_height` to four blocks above it, and
    /// the box counts, not the feet: a four-block box whose top only touches
    /// the bottom is in (`getY() + getBbHeight() < cloudBottom` is false), and
    /// so are feet exactly at the top (`getY() <= cloudTop`), but not above it.
    #[test]
    #[ignore = "daily"]
    fn the_cloud_band_is_the_four_blocks_over_its_bottom() {
        let dim = cloudy(0.8);
        let mut seen = None;
        let ran = with_test_world(&[], |w, types| {
            let mut w = MobWorld::clone(w);
            w.dimension_type = dim;
            // 116 + 4 == 120: the box top exactly at the bottom of the band.
            let mut top_at_bottom = hurt_ghast(types, 116.0);
            // 120 + 4: the feet exactly at the top of the band, and above it.
            let mut feet_at_top = hurt_ghast(types, 124.0);
            let mut feet_above = hurt_ghast(types, 124.5);
            seen = Some((
                health_after(&mut top_at_bottom, &w, 20),
                health_after(&mut feet_at_top, &w, 20),
                health_after(&mut feet_above, &w, 20),
            ));
        });
        if !ran {
            return;
        }
        assert_eq!(
            seen,
            Some((5.0, 5.0, 4.0)),
            "a box top at 120 and feet at 124 are in the clouds, feet at 124.5 are not"
        );
    }

    /// A dimension whose `visual/cloud_color` is transparent has no clouds to
    /// stand in (the Nether and the End), so the slow interval stays.
    #[test]
    #[ignore = "daily"]
    fn a_dimension_without_clouds_never_counts_as_in_them() {
        let dim = cloudy(0.0);
        let mut seen = None;
        let ran = with_test_world(&[], |w, types| {
            let mut w = MobWorld::clone(w);
            w.dimension_type = dim;
            let mut m = hurt_ghast(types, 120.0);
            seen = Some((health_after(&mut m, &w, 20), health_after(&mut m, &w, 600)));
        });
        if !ran {
            return;
        }
        assert_eq!(seen, Some((4.0, 5.0)), "no cloud colour: the slow heal");
    }

    /// The other half of `isFastHealing`: `Level.precipitationAt` at the
    /// block position, which the cloud test must not replace.
    #[test]
    fn a_happy_ghast_in_the_rain_still_heals_every_second() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let Ok(biomes) = crate::biome::Biomes::load(
            &sunrise_assets::resource_source::ResourceRoot::directory(root),
        ) else {
            return;
        };
        let plains = biomes.id("minecraft:plains");
        let dim = cloudy(0.0);
        let mut seen = None;
        let ran = with_built_test_world(
            &[],
            |world, _| {
                let mut chunk = crate::chunk::Chunk::empty(0, 0);
                let qy = (120 - chunk.min_y()) >> 2;
                for qx in 0..4 {
                    for qz in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, plains);
                    }
                }
                world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
            },
            |w, types| {
                let mut w = MobWorld::clone(w);
                w.raining = true;
                w.dimension_type = dim;
                let mut m = hurt_ghast(types, 120.0);
                seen = Some(health_after(&mut m, &w, 20));
            },
        );
        if !ran {
            return;
        }
        assert_eq!(seen, Some(5.0), "rain over a wet biome: the fast heal");
    }
}

#[cfg(test)]
mod still_edge_tests {
    use super::*;
    use crate::mobs::{Species, TestMob};

    fn adult() -> TestMob {
        let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
        t.species = Species::HappyGhast;
        TestMob::new(1, std::sync::Arc::new(t), Vec3::new(1.5, 70.0, -2.5), 90.0)
    }

    fn set(g: &mut TestMob, timeout: i32) {
        set_still_timeout(&mut g.mob, &g.base, &mut g.synced, timeout);
    }

    /// `setServerStillTimeout` owes the trackers an exact pose only on its `<= 0` to `> 0` edge, once.
    #[test]
    fn only_the_positive_still_timeout_edge_owes_a_position_sync() {
        let mut g = adult();
        set(&mut g, 10);
        assert!(take_still_edge(&mut g.mob).is_some());
        assert!(take_still_edge(&mut g.mob).is_none(), "taken once");
        set(&mut g, 9);
        set(&mut g, 10);
        assert!(
            take_still_edge(&mut g.mob).is_none(),
            "a refresh while still is no edge"
        );
        set(&mut g, 0);
        assert!(
            take_still_edge(&mut g.mob).is_none(),
            "running out is no edge"
        );
        set(&mut g, 10);
        assert!(
            take_still_edge(&mut g.mob).is_some(),
            "the dismount's 0 -> 10 is an edge again"
        );
    }

    /// `setServerStillTimeout` builds the packet at the edge, so a later move in the same tick leaves it at the edge's pose.
    #[test]
    fn the_edge_keeps_the_pose_it_was_taken_at_when_the_ghast_moves_on() {
        let mut g = adult();
        g.base.yaw = 123.0;
        g.base.pitch = -7.5;
        g.base.flags.insert(BaseFlags::ON_GROUND);
        set(&mut g, 10);
        g.base = g.base.with_position(Vec3::new(9.0, 80.0, 9.0));
        g.base.yaw = 200.0;
        g.base.pitch = 30.0;
        g.base.flags.remove(BaseFlags::ON_GROUND);
        assert_eq!(
            take_still_edge(&mut g.mob),
            Some(StillEdgePose {
                position: [1.5, 70.0, -2.5],
                yaw: 123.0,
                pitch: -7.5,
                on_ground: true,
            })
        );
    }
}
