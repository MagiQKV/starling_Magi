//! Tamable animals (`TamableAnimal`): wolves with their variants, taming,
//! sitting, following and defending the owner, begging, anger and shaking
//! off water (`Wolf`, `WolfModel`).
use super::{
    Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, PlayerView, Species, Who,
    anim::{Poses, State},
    goals::{
        Breed, Cx, Float, Goal, HurtByTarget, JUMP, LOOK, LeapAtTarget, LookAtPlayer, MOVE,
        MeleeAttack, NearestTarget, Panic, Prey, RandomLookAround, Stroll, TARGET, goal_clone,
        reduced,
    },
};
use crate::items::BlockTagFlags;
use crate::store::base::{BaseFlags, EntityBase};
use std::f32::consts::PI;
use sunrise_core::geometry::trig::{DEG_TO_RAD, Mth};
use sunrise_core::{
    geometry::{Aabb, Axis, Vec3},
    mth,
    random::RandomSource,
};

/// The default collar: red.
pub const RED: u8 = 14;

// AnimState slots: begging interest and the shake animation.
pub const INTEREST: usize = 0;
pub const SHAKE: usize = 1;

pub fn register(m: &mut Mob) {
    m.extra.color = RED;
    let food = m.kind.food.clone();
    let g = &mut m.ai.goals;
    g.add(1, Float);
    // `TamableAnimalPanicGoal(this, 1.5, PANIC_ENVIRONMENTAL_CAUSES)`.
    let mut panic = Panic::new(1.5);
    panic.environmental = true;
    g.add(1, TamePanic(panic));
    g.add(2, SitWhenOrdered);
    g.add(3, AvoidLlamas::new());
    g.add(4, LeapAtTarget::new(0.4));
    g.add(5, MeleeAttack::new(1.0, true));
    g.add(6, FollowOwner::new(1.0, 10.0, 2.0));
    g.add(7, Breed::new(1.0));
    g.add(8, Stroll::avoiding_water(1.0));
    g.add(9, Beg { food, ticks: 0 });
    g.add(10, LookAtPlayer::new(8.0));
    g.add(10, RandomLookAround::default());
    m.ai.targets.add(1, OwnerHurtBy);
    m.ai.targets.add(2, OwnerHurt { victim: None });
    m.ai.targets.add(3, HurtByTarget::new().alert());
    m.ai.targets.add(
        4,
        NearestTarget::player(true).when(|m, _, w| angry_at_player(m, w)),
    );
    m.ai.targets.add(
        5,
        NonTameTarget::new(NearestTarget::new(Prey::Filter(wolf_prey), false)),
    );
    m.ai.targets.add(
        6,
        NonTameTarget::new(NearestTarget::new(Prey::Filter(baby_turtle_on_land), false)),
    );
    m.ai.targets.add(
        7,
        NearestTarget::species(
            &[
                Species::Skeleton,
                Species::Stray,
                Species::Bogged,
                Species::WitherSkeleton,
            ],
            false,
        ),
    );
}
/// `Parrot.registerGoals`: a tamed parrot sits when told to and follows its
/// owner from five blocks away; it wanders to trees (`ParrotWanderGoal`) and
/// lands on its owner's shoulder.
pub(crate) fn register_parrot(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, TamePanic(Panic::new(1.25)));
    g.add(0, Float);
    g.add(1, LookAtPlayer::new(8.0));
    g.add(2, SitWhenOrdered);
    g.add(2, FollowOwner::new(1.0, 5.0, 1.0));
    g.add(2, Stroll::parrot(1.0));
    g.add(3, LandOnOwnersShoulder);
    g.add(3, super::goals::FollowMob::new(1.0, 3.0, 7.0));
}
/// `LandOnOwnersShoulderGoal`: a standing parrot, 100 ticks old, lands on
/// the shoulder of the owner it touches; the host does the landing.
#[derive(Clone, Debug)]
struct LandOnOwnersShoulder;
impl Goal for LandOnOwnersShoulder {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // ShoulderRidingEntity.canSitOnShoulder: rideCooldownCounter > 100.
        is_owner(m, cx.w)
            && owner(m, cx.w).is_some_and(|(_, _, spectator)| !spectator)
            && !m.extra.sitting
            && cx.base.tick_count > 100
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // `!isInSittingPose()`: an ordered parrot still in the water may land.
        if !m.extra.sitting_pose
            && m.extra.leash.is_none()
            && is_owner(m, cx.w)
            && cx
                .w
                .selected_player()
                .is_some_and(|p| m.bounds(cx.base).intersects(p.bounds))
        {
            cx.events
                .push(cx.w.route_player_event(MobEvent::ParrotToShoulder {
                    mob: cx.base.id.get(),
                }));
        }
    }
}
/// `NonTameRandomTargetGoal`: a tameable mob's prey target, only while it is
/// wild. Vanilla re-tests the subclass selector while hunting, so a baby
/// turtle that enters water stops being hunted.
#[derive(Clone, Debug)]
struct NonTameTarget(NearestTarget);
impl NonTameTarget {
    fn new(inner: NearestTarget) -> Self {
        Self(inner.named("NonTameRandomTargetGoal"))
    }
    fn prey_matches(prey: &Prey, who: Who, w: &MobWorld) -> bool {
        match (prey, who) {
            (Prey::Player, who) => who == Who::Player,
            (_, Who::Player) => false,
            (prey, Who::Mob(id)) => w.seen(id).is_some_and(|s| prey.accepts_mob(s, w)),
        }
    }
}
impl Goal for NonTameTarget {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn name(&self) -> &'static str {
        "NonTameRandomTargetGoal"
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.extra.tame && self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(who) = m.ai.target else {
            return false;
        };
        Self::prey_matches(&self.0.prey, who, cx.w) && self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}
/// `Turtle.BABY_ON_LAND_SELECTOR`: a baby turtle out of water.
fn baby_turtle_on_land(s: &super::Seen) -> bool {
    s.species == Species::Turtle && s.baby && !s.in_water
}
/// `Wolf.PREY_SELECTOR`: sheep, rabbits and foxes.
fn wolf_prey(s: &super::Seen) -> bool {
    matches!(s.species, Species::Sheep | Species::Rabbit | Species::Fox)
}
/// `NeutralMob.isAngryAt(player)`: the player the anger names, or, with the
/// `universal_anger` rule on and no anger target left, any player. Creative and
/// spectator players are dropped first (`isValidPlayerTarget`), by the goal's
/// `can_target_player`.
pub(super) fn angry_at_player(m: &Mob, w: &MobWorld) -> bool {
    m.extra.angry_at == Some(Who::Player)
        || (w.universal_anger && m.extra.anger > 0 && m.extra.angry_at.is_none())
}
/// `Wolf.isAngry`.
pub fn angry(m: &Mob) -> bool {
    m.extra.anger > 0
}
/// `TamableAnimal.setTame(tame, true)`; only `Wolf.applyTamingSideEffects` has side effects.
pub fn set_tame(m: &mut Mob, synced: &mut MobSyncedWork, tame: bool) {
    use super::finalize::{Attr, set_base};
    m.extra.tame = tame;
    if m.species() != Species::Wolf {
        return;
    }
    set_base(m, Attr::MaxHealth, if tame { 40.0 } else { 8.0 });
    if tame {
        synced.set_health(m.attrs.max_health.min(40.0));
    }
}
/// `TamableAnimal.getOwner`: the player the saved owner UUID names, when it
/// is the one this mob sees; anyone else nearby is not its owner.
fn owner_view<'a>(m: &Mob, w: &'a MobWorld) -> Option<&'a PlayerView> {
    owner_player(m, w).map(|(view, _)| view)
}
/// [`owner_view`] with the owner's entity id: the player the tick sees, or, when the
/// tick holds every player of the level, the one the saved UUID names wherever
/// they stand (`getPlayerByUUID`).
fn owner_player<'a>(m: &Mob, w: &'a MobWorld) -> Option<(&'a PlayerView, Option<u32>)> {
    if !m.extra.tame {
        return None;
    }
    let owner = m.extra.owner?;
    if let Some(p) = w.selected_player().filter(|p| p.uuid == owner) {
        return Some((p, w.selected_player_identity().map(|(_, id)| id)));
    }
    let p = w.player_selection?.by_uuid(owner)?;
    Some((&p.view, Some(p.entity_id)))
}
/// The owner's position, eye height and spectator flag when tame.
fn owner(m: &Mob, w: &MobWorld) -> Option<(Vec3, f64, bool)> {
    let p = owner_view(m, w)?;
    Some((p.position, p.eye[1], p.spectator))
}
/// Whether the player the mob sees is the one saved as its owner (with
/// guests on, that player is whoever stands nearest).
fn is_owner(m: &Mob, w: &MobWorld) -> bool {
    w.selected_player()
        .is_some_and(|p| owned_by(m.extra.owner, p.uuid))
}
/// Whether `uuid` is the saved owner. A host with no UUID yet owns what it
/// tamed under the placeholder `[0, 0, 0, 1]`.
pub fn owned_by(owner: Option<[i32; 4]>, uuid: [i32; 4]) -> bool {
    owner.is_some_and(|o| o == uuid || (o == [0, 0, 0, 1] && uuid == [0; 4]))
}
/// `TamableAnimal.unableToMoveToOwner`: ordered to sit, riding something
/// (`isPassenger`), on a lead or holding one's data until it is found after
/// loading (`mayBeLeashed`), or an owner who is a spectator.
fn unable_to_move_to_owner(m: &Mob, w: &MobWorld) -> bool {
    m.extra.sitting
        || m.extra.passenger
        || m.extra.leash.is_some()
        || m.extra.leash_pending.is_some()
        || owner_view(m, w).is_some_and(|p| p.spectator)
}
/// `TamableAnimal.tryToTeleportToOwner`: ten tries around the owner.
fn teleport_to_owner(m: &mut Mob, base: &mut EntityBase, w: &MobWorld) {
    let Some((at, _, _)) = owner(m, w) else {
        return;
    };
    let block = [
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    ];
    for _ in 0..10 {
        let xd = m.random.next_int_bound(7).unwrap_or(0) - 3;
        let zd = m.random.next_int_bound(7).unwrap_or(0) - 3;
        if xd.abs() < 2 && zd.abs() < 2 {
            continue;
        }
        let yd = m.random.next_int_bound(3).unwrap_or(0) - 1;
        let p = [block[0] + xd, block[1] + yd, block[2] + zd];
        if can_teleport_to(m, w, p) {
            super::living::teleports::snap_to_with(
                m,
                base,
                Vec3::new(
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]),
                    f64::from(p[2]) + 0.5,
                ),
                w.section_writer.clone(),
            );
            m.nav_stop();
            return;
        }
    }
}
/// `TamableAnimal.canTeleportTo`: walkable, not on leaves (unless it can
/// fly, `Parrot.canFlyToOwner`), no collision.
fn can_teleport_to(m: &Mob, w: &MobWorld, p: [i32; 3]) -> bool {
    let below = w.facts.get(w.world.block(p[0], p[1] - 1, p[2]));
    let flies = m.species() == Species::Parrot;
    if !below.full_collision || (!flies && w.has_tag("minecraft:leaves", &below.name)) {
        return false;
    }
    let here = w.facts.get(w.world.block(p[0], p[1], p[2]));
    if here.fluid != crate::blocks::Fluid::None {
        return false;
    }
    let half = f64::from(m.width()) / 2.0;
    let (x, y, z) = (
        f64::from(p[0]) + 0.5,
        f64::from(p[1]),
        f64::from(p[2]) + 0.5,
    );
    w.no_collision(Aabb::new(
        Vec3::new(x - half, y, z - half),
        Vec3::new(x + half, y + f64::from(m.height()), z + half),
    ))
}
fn owner_distance_sqr(m: &Mob, base: &EntityBase, w: &MobWorld) -> Option<f64> {
    owner(m, w).map(|(at, _, _)| m.distance_sqr(base, at))
}

/// `TamableAnimal.TamableAnimalPanicGoal`: the wrapped `PanicGoal` is built
/// with the damage tag its species fears (`#panic_environmental_causes` for a
/// wolf, the default `#panic_causes` for a cat or parrot), and a panic
/// teleports a pet to a far owner.
#[derive(Clone, Debug)]
struct TamePanic(Panic);
impl Goal for TamePanic {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if !unable_to_move_to_owner(m, cx.w)
            && owner_distance_sqr(m, cx.base, cx.w).is_some_and(|d| d >= 144.0)
        {
            teleport_to_owner(m, cx.base, cx.w);
        }
        self.0.tick(m, cx);
    }
}
/// `SitWhenOrderedToGoal`.
#[derive(Clone, Debug)]
struct SitWhenOrdered;
impl Goal for SitWhenOrdered {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.sitting && !m.extra.tame {
            return false;
        }
        if cx.base.flags.contains(BaseFlags::IN_WATER)
            || !cx.base.flags.contains(BaseFlags::ON_GROUND)
        {
            return false;
        }
        match owner_distance_sqr(m, cx.base, cx.w) {
            None => true,
            Some(d) => {
                let attacked = owner_view(m, cx.w).is_some_and(|p| p.hurt_by.is_some());
                !(d < 144.0 && attacked) && m.extra.sitting
            }
        }
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.sitting
    }
    /// `SitWhenOrderedToGoal.start`: stop and sit. A wolf's begging tilt is
    /// `BegGoal`'s to end, and a cat lying down gets up when its relax goal
    /// stops.
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
        m.extra.sitting_pose = true;
    }
    /// `SitWhenOrderedToGoal.stop`.
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.sitting_pose = false;
    }
}
/// `Wolf.WolfAvoidEntityGoal`: untamed wolves flee llamas.
#[derive(Clone, Debug)]
struct AvoidLlamas(super::goals::AvoidEntity);
impl AvoidLlamas {
    fn new() -> Self {
        Self(super::goals::AvoidEntity::new(
            super::goals::Avoid::Species(vec![Species::Llama, Species::TraderLlama]),
            24.0,
            1.5,
            1.5,
        ))
    }
}
/// `Wolf.WolfAvoidEntityGoal`: a wild wolf runs from a llama, the more
/// likely the stronger it is (`strength >= random.nextInt(5)`), and drops
/// its target while it does.
impl Goal for AvoidLlamas {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "WolfAvoidEntityGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !self.0.can_use(m, cx) {
            return false;
        }
        // Seen.secondary_variant is the llama's strength (`variant2`).
        let Some(strength) = self
            .0
            .found
            .and_then(|id| cx.w.seen(id))
            .map(|s| s.secondary_variant)
        else {
            return false;
        };
        !m.extra.tame && i32::from(strength) >= m.random.next_int_bound(5).unwrap_or(0)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
        self.0.tick(m, cx)
    }
}
/// `FollowOwnerGoal(speed, startDistance, stopDistance)`.
#[derive(Clone, Debug)]
struct FollowOwner {
    speed: f64,
    start: f64,
    stop: f64,
    recalc: i32,
}
impl FollowOwner {
    fn new(speed: f64, start: f64, stop: f64) -> Self {
        Self {
            speed,
            start,
            stop,
            recalc: 0,
        }
    }
}
impl Goal for FollowOwner {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(d) = owner_distance_sqr(m, cx.base, cx.w) else {
            return false;
        };
        !unable_to_move_to_owner(m, cx.w) && d >= self.start * self.start
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.ai.nav.is_done() || unable_to_move_to_owner(m, cx.w) {
            return false;
        }
        owner_distance_sqr(m, cx.base, cx.w).is_some_and(|d| d > self.stop * self.stop)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.recalc = 0;
        m.set_malus(super::path::PathType::Water, 0.0);
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
        let water = super::path::PathType::Water.malus();
        m.set_malus(super::path::PathType::Water, water);
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some((at, eye, _)) = owner(m, cx.w) else {
            return;
        };
        let far = m.distance_sqr(cx.base, at) >= 144.0;
        if !far {
            let max = m.max_head_x_rot();
            m.look_at_speed([at.x, eye, at.z], 10.0, max);
        }
        self.recalc -= 1;
        if self.recalc <= 0 {
            self.recalc = reduced(10);
            if far {
                teleport_to_owner(m, cx.base, cx.w);
            } else {
                m.nav_move_to_entity(
                    cx.base,
                    cx.synced.read(),
                    cx.w,
                    [at.x, at.y, at.z],
                    0,
                    self.speed,
                );
            }
        }
    }
}
/// `OwnerHurtByTargetGoal`: attack what hurt the owner. Its `timestamp` is
/// [`crate::mobs::ai::Ai::owner_hurt_by_timestamp`].
#[derive(Clone, Debug)]
struct OwnerHurtBy;
impl Goal for OwnerHurtBy {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        TARGET
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame || m.extra.sitting {
            return false;
        }
        let Some((_, owner_id)) = owner_player(m, cx.w) else {
            return false;
        };
        let Some((who, at)) = owner_view(m, cx.w).and_then(|p| p.hurt_by) else {
            return false;
        };
        if at == m.ai.owner_hurt_by_timestamp {
            return false;
        }
        match (who, cx.w.player_selection) {
            (Who::Mob(id), Some(players)) if players.get(id).is_some() => {
                wants_to_attack_player(m, cx.base, cx.synced.read(), cx.w, players, owner_id, id)
            }
            _ => wants_to_attack(m, cx.base, cx.w, who),
        }
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target
            .and_then(|t| cx.w.target_info(t))
            .is_some_and(|t| t.alive)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some((who, at)) = owner_view(m, cx.w).and_then(|p| p.hurt_by) else {
            return;
        };
        // A player attacker becomes the tick's selected player, as for `OwnerHurt`.
        let target = match (who, cx.w.player_selection) {
            (Who::Mob(id), Some(players)) if players.select(id) => Who::Player,
            _ => who,
        };
        if target == Who::Player {
            m.ai.seen_cache.retain(|(who, _)| *who != Who::Player);
        }
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, Some(target));
        m.ai.owner_hurt_by_timestamp = at;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
    }
}
/// `OwnerHurtTargetGoal`: attack what the owner attacks. Its `timestamp` is
/// [`crate::mobs::ai::Ai::owner_hurt_timestamp`].
#[derive(Clone, Debug)]
struct OwnerHurt {
    /// `ownerLastHurt`: the victim `can_use` checked, which `start` targets.
    victim: Option<u32>,
}
impl Goal for OwnerHurt {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        TARGET
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame || m.extra.sitting {
            return false;
        }
        let Some((owner, owner_id)) = owner_player(m, cx.w) else {
            return false;
        };
        let Some((id, at)) = owner.last_hurt else {
            return false;
        };
        if at == m.ai.owner_hurt_timestamp {
            return false;
        }
        self.victim = Some(id);
        match cx.w.player_selection.filter(|s| s.get(id).is_some()) {
            Some(players) => {
                wants_to_attack_player(m, cx.base, cx.synced.read(), cx.w, players, owner_id, id)
            }
            None => wants_to_attack(m, cx.base, cx.w, Who::Mob(id)),
        }
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.ai.target
            .and_then(|t| cx.w.target_info(t))
            .is_some_and(|t| t.alive)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(id) = self.victim else {
            return;
        };
        // A player victim becomes the tick's selected player, so `Who::Player`, the
        // events that act on it and the mob's binding after the tick all name them.
        let target = match cx.w.player_selection {
            Some(players) if players.select(id) => {
                m.ai.seen_cache.retain(|(who, _)| *who != Who::Player);
                Who::Player
            }
            _ => Who::Mob(id),
        };
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, Some(target));
        if let Some((_, at)) = owner_view(m, cx.w).and_then(|p| p.last_hurt) {
            m.ai.owner_hurt_timestamp = at;
        }
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
    }
}
/// `Wolf.wantsToAttack`: never creepers, ghasts, tame cats and parrots, or a
/// tame wolf of the same owner.
fn wants_to_attack(m: &Mob, base: &EntityBase, w: &MobWorld, who: Who) -> bool {
    let Who::Mob(id) = who else {
        return false;
    };
    if id == base.id.get() {
        return false;
    }
    let Some(s) = w.seen(id) else {
        return false;
    };
    // `TargetingConditions.test` starts with `canBeSeenByAnyone`.
    if !s.alive {
        return false;
    }
    match s.species {
        Species::Creeper | Species::Ghast => false,
        Species::Wolf => !s.tame || s.owner != m.extra.owner,
        Species::Cat | Species::Parrot => !s.tame,
        Species::Horse | Species::Donkey | Species::Mule | Species::Llama => !s.tame,
        _ => true,
    }
}
/// Whether a pet's owner goals need a player other than the one its tick sees, so the
/// mob tick builds the level's player views for it (`TamableAnimal.getOwner`,
/// `OwnerHurtTargetGoal` and `OwnerHurtByTargetGoal` resolve players by identity): its
/// owner is one of `others`, or it is a wolf whose owner, the player it sees, hurt or
/// was hurt by a player (`is_player`) since the goal last started.
pub fn reads_another_player<'v>(
    m: &Mob,
    seen: Option<&PlayerView>,
    mut others: impl Iterator<Item = &'v PlayerView>,
    is_player: impl Fn(u32) -> bool,
) -> bool {
    // The pets the mob tick binds to their owner: the ones with owner goals.
    if !matches!(m.species(), Species::Wolf | Species::Cat | Species::Parrot) {
        return false;
    }
    let Some(owner) = m.extra.owner.filter(|_| m.extra.tame) else {
        return false;
    };
    match seen.filter(|p| p.uuid == owner) {
        Some(p) => {
            m.species() == Species::Wolf
                && (p
                    .last_hurt
                    .is_some_and(|(id, at)| at != m.ai.owner_hurt_timestamp && is_player(id))
                    || p.hurt_by.is_some_and(|(who, at)| {
                        at != m.ai.owner_hurt_by_timestamp
                            && matches!(who, Who::Mob(id) if is_player(id))
                    }))
        }
        None => others.any(|p| p.uuid == owner),
    }
}
/// `OwnerHurtTargetGoal.canUse` for a player the owner hurt: `TargetGoal.canAttack`
/// with `TargetingConditions.DEFAULT` (`forCombat()`, unranged, in sight), then
/// `Wolf.wantsToAttack`'s player branch, `ServerPlayer.canHarmPlayer`: the `pvp` game
/// rule, and the owner's team letting its players hurt the victim's
/// (`Player.canHarmPlayer`). The victim is read through a peek, so the tick still sees
/// the owner until the goal starts; the sight it measures leaves the cache with it,
/// since the cache names the selected player only as `Who::Player`.
fn wants_to_attack_player(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    players: &crate::mobs::player_selection::PlayerSelection,
    owner: Option<u32>,
    victim: u32,
) -> bool {
    let teams = &w.teams;
    let victim_team = teams.of_player(victim);
    // `TargetingConditions.test` refuses an ally: `TamableAnimal.considersEntityAsAlly`
    // asks the owner, and the victim's team is allied to the pet's `getTeam`, its own
    // or else its owner's.
    let owner_team = owner.and_then(|id| teams.of_player(id));
    if Some(victim) == owner
        || crate::scoreboard::teams_allied(owner_team, victim_team)
        || crate::scoreboard::teams_allied(teams.of(Who::Mob(base.id.get())), victim_team)
        || !w.pvp
        || !crate::scoreboard::teams_allow_damage(owner_team, victim_team)
    {
        return false;
    }
    let cached =
        m.ai.seen_cache
            .iter()
            .position(|(who, _)| *who == Who::Player);
    let kept = cached.map(|i| m.ai.seen_cache.swap_remove(i));
    let attackable = players
        .peek(victim, || m.can_target_player(base, synced, w, -1.0, true))
        .unwrap_or(false);
    m.ai.seen_cache.retain(|(who, _)| *who != Who::Player);
    m.ai.seen_cache.extend(kept);
    attackable
}
/// `BegGoal`: tilt the head at a player holding something interesting.
#[derive(Clone, Debug)]
struct Beg {
    food: std::sync::Arc<[String]>,
    ticks: i32,
}
impl Beg {
    fn interesting(&self, w: &MobWorld) -> bool {
        let Some(p) = w.selected_player() else {
            return false;
        };
        let held = |i: &Option<std::sync::Arc<str>>| {
            // `BegGoal.playerHoldingInteresting`: a bone or food, tame or not.
            i.as_deref()
                .is_some_and(|i| i == "minecraft:bone" || self.food.iter().any(|f| f == i))
        };
        p.alive && (held(&p.main_hand) || held(&p.off_hand))
    }
}
impl Goal for Beg {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        cx.w.selected_player()
            .is_some_and(|p| p.alive && !p.spectator && m.distance_sqr(cx.base, p.position) <= 64.0)
            && self.interesting(cx.w)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        cx.w.selected_player()
            .is_some_and(|p| p.alive && m.distance_sqr(cx.base, p.position) <= 64.0)
            && self.ticks > 0
            && self.interesting(cx.w)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.flag = true;
        self.ticks = reduced(40 + m.random.next_int_bound(40).unwrap_or(0));
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.flag = false;
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = cx.w.selected_player() {
            let max = m.max_head_x_rot();
            m.look_at_speed([p.position.x, p.eye[1], p.position.z], 10.0, max);
        }
        self.ticks -= 1;
    }
}
/// `NeutralMob.isValidPlayerTarget`: a player in survival or adventure, off
/// peaceful.
fn valid_player_target(w: &MobWorld) -> bool {
    w.selected_player()
        .is_some_and(|p| !p.creative && !p.spectator)
        && w.difficulty.id != 0
}
/// `NeutralMob.stopBeingAngry`.
fn stop_being_angry(m: &mut Mob, base: &EntityBase) {
    stop_being_angry_with_world(m, base.tick_count, None);
}

fn stop_being_angry_with_world(
    m: &mut Mob,
    tick: u32,
    world: Option<(&mut EntityBase, MobSyncedRef<'_>, &MobWorld)>,
) {
    // setLastHurtByMob(null) also stamps the time.
    m.ai.last_hurt_by = None;
    m.ai.last_hurt_by_ref = None;
    m.ai.last_hurt_by_time = tick as i32;
    if let Some((base, synced, world)) = world {
        m.set_ai_target(base, synced, world, None);
    } else {
        m.ai.target = None;
    }
    m.extra.angry_at = None;
    super::neutral_anger::stop(m);
}
/// `NeutralMob.playerDied`: the anger at the player who died ends.
pub fn forgive_dead_player(m: &mut Mob, base: &EntityBase) {
    if m.extra.angry_at == Some(Who::Player) {
        stop_being_angry(m, base);
    }
}
/// `NeutralMob.updatePersistentAnger(level, true)` from `Wolf.aiStep` and
/// `IronGolem.aiStep`: any target (the attacker, a pack-mate's attacker the
/// `HurtByTargetGoal` alert gave it, prey, the owner's enemy, a golem's
/// monster) is the anger's target, and the 20 to 39 seconds of
/// `PERSISTENT_ANGER_TIME` (the same for both) start over every tick it is held.
/// Without a target the anger runs out (`extra.anger` counts down to the end
/// time), and anger at a mob ends when that mob dies.
pub(super) fn update_persistent_anger(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) {
    let angry_at = m.extra.angry_at;
    if let Some(target @ Who::Mob(id)) = m.ai.target
        && w.seen(id).is_none_or(|s| !s.alive)
        && angry_at == Some(target)
    {
        stop_being_angry_with_world(m, base.tick_count, Some((&mut *base, synced, w)));
        return;
    }
    // Mob.getTarget: a player in creative or spectator mode is no target.
    let target = m.ai.target.filter(|t| {
        *t != Who::Player
            || w.selected_player()
                .is_some_and(|p| !p.creative && !p.spectator)
    });
    if let Some(target) = target {
        m.extra.angry_at = Some(target);
        // Wolf.startPersistentAngerTimer: TimeUtil.rangeOfSeconds(20, 39).
        m.extra.anger = 400 + m.random.next_int_bound(381).unwrap_or(0);
    } else if m.extra.anger > 0 {
        m.extra.anger -= 1;
    }
    if angry_at.is_some()
        && m.extra.anger == 0
        && !(target == Some(Who::Player) && valid_player_target(w))
    {
        stop_being_angry_with_world(m, base.tick_count, Some((&mut *base, synced, w)));
    }
    // The anger's target as it was when the tick began, once it is found: a
    // player who is not here yet (a reloaded wolf ticks before the player
    // joins) keeps the anger.
    if angry_at == Some(Who::Player)
        && w.selected_player()
            .is_some_and(|p| p.creative || p.spectator || w.difficulty.id == 0)
    {
        stop_being_angry_with_world(m, base.tick_count, Some((&mut *base, synced, w)));
    }
}
/// The part of `Wolf.tick` both sides run: `interestedAngle` eases toward 1
/// while the wolf begs (`isInterested`, `DATA_INTERESTED_ID`), toward 0
/// otherwise, for `getHeadRollAngle`.
pub(crate) fn interest_tick(m: &mut Mob) {
    let goal = if m.extra.flag { 1.0 } else { 0.0 };
    m.anim.vo[INTEREST] = m.anim.v[INTEREST];
    m.anim.v[INTEREST] += (goal - m.anim.v[INTEREST]) * 0.4;
}
/// `Wolf.tick` / `aiStep`: anger, begging tilt and shaking off water.
pub fn ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    update_persistent_anger(m, base, synced.read(), w);
    if !synced.alive() {
        return;
    }
    interest_tick(m);
    // isWet (extra.flag2), isShaking (counter2 > 0).
    let wet = base.flags.contains(BaseFlags::IN_WATER) || super::ai::in_rain(m, base, w);
    server_shake(m, base, wet, events);
}
/// A server's wolf: `Wolf.aiStep` starts shaking a wet wolf that stands on
/// the ground and is not pathing, and tells the clients (entity event 8),
/// then `Wolf.tick` runs the shake (`shake_tick`). `wet` is
/// `isInWaterOrRain`.
pub(crate) fn server_shake(m: &mut Mob, base: &EntityBase, wet: bool, events: &mut Vec<MobEvent>) {
    if m.extra.flag2
        && m.extra.counter2 == 0
        && m.ai.nav.is_done()
        && base.flags.contains(BaseFlags::ON_GROUND)
    {
        start_shaking(m);
        broadcast(base, events, 8);
    }
    shake_tick(m, base, wet, true, events);
}
/// `Wolf.tick` for a wolf of a server (`rain` is `isInRain` at the wolf):
/// a client knows it is wet on its own, starts and cancels the shake from
/// the server's entity events (`entity_event`) and draws the splashes.
pub fn client_tick(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rain: bool,
    events: &mut Vec<MobEvent>,
) {
    if synced.alive() {
        shake_tick(
            m,
            base,
            base.flags.contains(BaseFlags::IN_WATER) || rain,
            false,
            events,
        );
    }
}
/// `Entity.isInRain`, for a client's wolves.
pub fn in_rain(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    super::ai::in_rain(m, base, w)
}
/// `Wolf.handleEntityEvent`: 8 starts the shake, 56 cancels it.
pub fn entity_event(m: &mut Mob, event: u8) {
    match event {
        8 => start_shaking(m),
        56 => cancel_shake(m),
        _ => {}
    }
}
/// `isShaking = true`, `shakeAnim` and `shakeAnimO` from 0.
fn start_shaking(m: &mut Mob) {
    m.extra.counter2 = 1;
    m.anim.v[SHAKE] = 0.0;
    m.anim.vo[SHAKE] = 0.0;
}
/// `Wolf.die`: the wet and shake state is cleared before the rest of the
/// death, so a wolf killed mid-shake does not shake on the ground.
pub fn die(m: &mut Mob) {
    m.extra.flag2 = false;
    cancel_shake(m);
}
/// `Wolf.cancelShake`: it stays wet.
fn cancel_shake(m: &mut Mob) {
    m.extra.counter2 = 0;
    m.anim.v[SHAKE] = 0.0;
    m.anim.vo[SHAKE] = 0.0;
}
fn broadcast(base: &EntityBase, events: &mut Vec<MobEvent>, event: i8) {
    events.push(MobEvent::EntityEvent {
        mob: base.id.get(),
        event,
        at: base.position().components(),
    });
}
/// The wet and shaking part of `Wolf.tick`. In water or rain the wolf is
/// wet, and a server cancels its shake (entity event 56). Out of it a
/// shaking wolf shakes for 2 (`shakeAnim` by 0.05 a tick), dry at the end,
/// with splashes past 0.4 (drawn by a client). The sound is the server's:
/// `Entity.playSound` plays nothing on a client (`ClientLevel.playSound`
/// with no player).
fn shake_tick(m: &mut Mob, base: &EntityBase, wet: bool, server: bool, events: &mut Vec<MobEvent>) {
    let shaking = m.extra.counter2 > 0;
    if wet {
        m.extra.flag2 = true;
        if shaking && server {
            broadcast(base, events, 56);
            cancel_shake(m);
        }
    } else if shaking {
        if m.anim.v[SHAKE] == 0.0 {
            let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
            if server {
                events.push(MobEvent::Sound(
                    "entity.wolf.shake",
                    m.center(base).components(),
                    0.4,
                    pitch,
                ));
                // Wolf.tick: `gameEvent(GameEvent.ENTITY_ACTION)` with the sound (a client's
                // level hears no game events).
                events.push(MobEvent::GameEvent {
                    event: "minecraft:entity_action",
                    at: base.position().components(),
                    source: base.id.get(),
                    state: sunrise_world::registry::BlockStateId(0),
                });
            }
        }
        m.anim.vo[SHAKE] = m.anim.v[SHAKE];
        m.anim.v[SHAKE] += 0.05;
        if m.anim.vo[SHAKE] >= 2.0 {
            m.extra.flag2 = false;
            cancel_shake(m);
        }
        if m.anim.v[SHAKE] > 0.4 {
            // The server draws the offsets too (its addParticle draws nothing).
            let position = base.position();
            let y = position.y as f32 + 0.8;
            let count = (((m.anim.v[SHAKE] - 0.4) * PI).msin() * 7.0) as i32;
            let half = m.width() * 0.5;
            let v = base.velocity;
            for _ in 0..count {
                let dx = (m.random.next_float() * 2.0 - 1.0) * half;
                let dz = (m.random.next_float() * 2.0 - 1.0) * half;
                events.push(MobEvent::ParticleAt {
                    kind: "splash",
                    at: [
                        position.x + f64::from(dx),
                        f64::from(y),
                        position.z + f64::from(dz),
                    ],
                    velocity: [v.x, v.y, v.z],
                });
            }
        }
    }
}
/// `Wolf.hurtServer`, `Parrot.hurtServer`: `setOrderedToSit(false)`. A
/// wolf's anger comes with the target (`HurtByTargetGoal`, then
/// `updatePersistentAnger`).
pub(crate) fn stand_when_hurt(m: &mut Mob) {
    m.extra.sitting = false;
}
/// `Wolf.getTailAngle`.
fn tail_angle(m: &Mob, synced: MobSyncedRef<'_>) -> f32 {
    if angry(m) {
        1.539_380_4
    } else if m.extra.tame {
        let max = m.attrs.max_health;
        let ratio = (max - synced.health()) / max;
        (0.55 - ratio * 0.4) * PI
    } else {
        PI / 5.0
    }
}
/// `WolfRenderState.getBodyRollAngle`.
fn body_roll(shake: f32, offset: f32) -> f32 {
    let p = ((shake + offset) / 1.8).clamp(0.0, 1.0);
    (p * PI).msin() * (p * PI * 11.0).msin() * 0.15 * PI
}
/// `WolfModel.setupAnim` with the adult and baby overrides.
pub fn anim(m: &Mob, synced: MobSyncedRef<'_>, s: &State, p: &mut Poses) {
    let (pos, speed) = (s.pos, s.speed);
    let baby = m.is_baby();
    if angry(m) {
        p.yrot("tail", 0.0);
    } else {
        p.yrot("tail", (pos * 0.6662).mcos() * 1.4 * speed);
    }
    if m.extra.sitting_pose {
        let age = if baby { 0.5 } else { 1.0 };
        let add = |p: &mut Poses, part: &str, x: f32, y: f32, z: f32| {
            let v = p.get(part);
            v[0] += x;
            v[1] += y;
            v[2] += z;
        };
        add(p, "body", 0.0, 4.0 * age, -2.0 * age);
        p.xrot("body", PI / 4.0);
        add(p, "tail", 0.0, 9.0 * age, -2.0 * age);
        add(p, "right_hind_leg", 0.0, 6.7 * age, -5.0 * age);
        p.xrot("right_hind_leg", PI * 3.0 / 2.0);
        add(p, "left_hind_leg", 0.0, 6.7 * age, -5.0 * age);
        p.xrot("left_hind_leg", PI * 3.0 / 2.0);
        p.xrot("right_front_leg", 5.811_947);
        add(p, "right_front_leg", 0.01 * age, 1.0 * age, 0.0);
        p.xrot("left_front_leg", 5.811_947);
        add(p, "left_front_leg", -0.01 * age, 1.0 * age, 0.0);
        if baby {
            let x = p.get("body")[3] - PI / 2.0;
            p.xrot("body", x);
        } else if p.has("upper_body") {
            p.get("upper_body")[1] += 2.0;
            p.xrot("upper_body", PI * 2.0 / 5.0);
            p.yrot("upper_body", 0.0);
        }
    } else {
        p.xrot("right_hind_leg", (pos * 0.6662).mcos() * 1.4 * speed);
        p.xrot("left_hind_leg", (pos * 0.6662 + PI).mcos() * 1.4 * speed);
        p.xrot("right_front_leg", (pos * 0.6662 + PI).mcos() * 1.4 * speed);
        p.xrot("left_front_leg", (pos * 0.6662).mcos() * 1.4 * speed);
    }
    // shakeOffWater
    let shake = m.anim.lerp(SHAKE, s.partial);
    let roll = m.anim.lerp(INTEREST, s.partial) * 0.15 * PI;
    p.zrot("body", body_roll(shake, -0.16));
    if baby {
        p.zrot("head", roll + body_roll(shake, 0.0));
        p.zrot("tail", body_roll(shake, -0.2));
    } else {
        if p.has("real_head") {
            p.zrot("real_head", roll + body_roll(shake, 0.0));
        }
        if p.has("upper_body") {
            p.zrot("upper_body", body_roll(shake, -0.08));
        }
        if p.has("real_tail") {
            p.zrot("real_tail", body_roll(shake, -0.2));
        }
    }
    p.xrot("head", s.x_rot * DEG_TO_RAD);
    p.yrot("head", s.y_rot * DEG_TO_RAD);
    p.xrot("tail", tail_angle(m, synced));
}
/// `Wolf.getWetShade` as a vertex colour.
pub fn tint(m: &Mob, partial: f32) -> u32 {
    if !m.extra.flag2 {
        return 0xFFFF_FFFF;
    }
    let shade = (0.75 + m.anim.lerp(SHAKE, partial) / 2.0 * 0.25).min(1.0);
    let c = (shade * 255.0) as u32;
    0xFF00_0000 | c << 16 | c << 8 | c
}
/// `Wolf.getTexture`: resolves the mob's `RegistryRef<WolfVariant>` through the
/// synced `minecraft:wolf_variant` table. An absent entry yields an empty key
/// so the renderer draws the missing texture rather than a built-in fallback.
pub fn texture(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&super::variants::VariantTables>,
) -> String {
    let Some(variants) = variants else {
        return String::new();
    };
    let Some(r) = synced.species().and_then(|s| s.wolf_variant()) else {
        return String::new();
    };
    let Some(entry) = variants.wolf.get(r) else {
        return String::new();
    };
    entry
        .texture(m.is_baby(), m.extra.tame, angry(m))
        .to_owned()
}

// Cat AnimState slots.
const LIE: usize = 0;
const LIE_TAIL: usize = 1;
const RELAX: usize = 2;

/// `Cat.registerGoals` (with `reassessTameGoals`' player avoidance).
pub(crate) fn register_cat(m: &mut Mob) {
    m.extra.color = RED;
    let food = m.kind.food.clone();
    let g = &mut m.ai.goals;
    g.add(1, Float);
    g.add(1, TamePanic(Panic::new(1.5)));
    g.add(2, SitWhenOrdered);
    g.add(3, CatRelaxOnOwner::default());
    g.add(4, CatTempt(super::goals::Tempt::new(0.6, food, true), None));
    g.add(
        5,
        CatLieOnBlock(super::goals::MoveToBlock {
            vertical_start: -2,
            ..super::goals::MoveToBlock::new(1.1, 8, 6)
        }),
    );
    g.add(6, FollowOwner::new(1.0, 10.0, 5.0));
    g.add(7, CatSitOnBlock(super::goals::MoveToBlock::new(0.8, 8, 1)));
    g.add(8, LeapAtTarget::new(0.3));
    g.add(9, OcelotAttack { attack_time: 0 });
    g.add(10, Breed::new(0.8));
    g.add(11, cat_stroll());
    g.add(12, LookAtPlayer::new(10.0));
    // `reassessTameGoals` adds the avoidance after `registerGoals`: goals run
    // in insertion order, so it comes last.
    g.add(
        4,
        CatAvoid(super::goals::AvoidEntity::new(
            super::goals::Avoid::Player,
            16.0,
            0.8,
            1.33,
        )),
    );
    m.ai.targets.add(
        1,
        NonTameTarget::new(NearestTarget::species(&[Species::Rabbit], false)),
    );
    m.ai.targets.add(
        1,
        NonTameTarget::new(NearestTarget::new(Prey::Filter(baby_turtle_on_land), false)),
    );
}
/// `Cat.registerGoals`: `WaterAvoidingRandomStrollGoal(this, 0.8, 1.0000001E-5F)`,
/// the ocelot's probability (a cat strolls out of water one tick in 100000).
pub(crate) fn cat_stroll() -> Stroll {
    let mut stroll = Stroll::avoiding_water(0.8);
    stroll.water_avoiding = Some(1.000_000_1e-5);
    stroll
}
/// `Ocelot.registerGoals`, then `reassessTrustingGoals` adds the player
/// avoidance last. A trusting ocelot (`Ocelot.mobInteract`, the `Trusting`
/// tag) neither runs from players nor is scared off while tempted.
pub(crate) fn register_ocelot(m: &mut Mob) {
    let food = m.kind.food.clone();
    let mut stroll = Stroll::avoiding_water(0.8);
    stroll.water_avoiding = Some(1.000_000_1e-5);
    let g = &mut m.ai.goals;
    g.add(1, Float);
    g.add(3, OcelotTempt(super::goals::Tempt::new(0.6, food, true)));
    g.add(7, LeapAtTarget::new(0.3));
    g.add(8, OcelotAttack { attack_time: 0 });
    g.add(9, Breed::new(0.8));
    g.add(10, stroll);
    g.add(11, LookAtPlayer::new(10.0));
    g.add(4, OcelotAvoid::new());
    m.ai.targets
        .add(1, NearestTarget::species(&[Species::Chicken], false));
    m.ai.targets.add(
        1,
        NearestTarget::new(Prey::Filter(baby_turtle_on_land), false),
    );
}
/// `Ocelot.OcelotTemptGoal(ocelot, 0.6, ocelot food, true)`.
#[derive(Clone, Debug)]
struct OcelotTempt(super::goals::Tempt);
impl Goal for OcelotTempt {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "OcelotTemptGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    // `OcelotTemptGoal.canScare`: `super.canScare() && !isTrusting()`.
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let trusting = ocelot_trusting(cx.synced.read());
        self.scared_unless_trusting(m, trusting, |t, m| t.can_use(m, cx))
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let trusting = ocelot_trusting(cx.synced.read());
        self.scared_unless_trusting(m, trusting, |t, m| t.can_continue(m, cx))
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let trusting = ocelot_trusting(cx.synced.read());
        self.scared_unless_trusting(m, trusting, |t, m| t.tick(m, cx))
    }
}
/// `Ocelot.isTrusting` of the synced slots; false for another kind.
fn ocelot_trusting(synced: MobSyncedRef<'_>) -> bool {
    synced.species().and_then(|s| s.trusting()) == Some(true)
}
/// `Cat.isRelaxStateOne` of the synced slots; false for another kind.
fn relax_one(synced: MobSyncedRef<'_>) -> bool {
    synced.species().and_then(|s| s.relax_one()) == Some(true)
}
/// `Cat.setRelaxStateOne`; nothing for another kind.
fn set_relax_one(synced: &mut MobSyncedWork, v: bool) {
    let _ = synced.species_mut().is_some_and(|s| s.set_relax_one(v));
}
impl OcelotTempt {
    /// Runs `f` with the tempt goal's `can_scare` off for a trusting ocelot.
    fn scared_unless_trusting<R>(
        &mut self,
        m: &mut Mob,
        trusting: bool,
        f: impl FnOnce(&mut super::goals::Tempt, &mut Mob) -> R,
    ) -> R {
        let scare = self.0.can_scare;
        self.0.can_scare = scare && !trusting;
        let result = f(&mut self.0, m);
        self.0.can_scare = scare;
        result
    }
}
/// `Ocelot.OcelotAvoidEntityGoal(ocelot, Player.class, 16.0F, 0.8, 1.33)`.
#[derive(Clone, Debug)]
struct OcelotAvoid(super::goals::AvoidEntity);
impl OcelotAvoid {
    fn new() -> Self {
        Self(super::goals::AvoidEntity::new(
            super::goals::Avoid::Player,
            16.0,
            0.8,
            1.33,
        ))
    }
}
impl Goal for OcelotAvoid {
    goal_clone!();
    #[inline]
    fn name(&self) -> &'static str {
        "OcelotAvoidEntityGoal"
    }
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    // `OcelotAvoidEntityGoal.canUse` and `canContinueToUse`: `!isTrusting() && super`.
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !ocelot_trusting(cx.synced.read()) && self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !ocelot_trusting(cx.synced.read()) && self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}
/// `TamableAnimal.readAdditionalSaveData`: the saved order sets the pose too.
pub(crate) fn restore_sitting(m: &mut Mob, ordered: bool) {
    m.extra.sitting = ordered;
    m.extra.sitting_pose = ordered;
}
/// `Cat.isInSittingPose`: `SitWhenOrderedToGoal` or a chest/bed goal.
pub fn cat_sitting(m: &Mob) -> bool {
    m.extra.sitting_pose
}
/// `Cat.CatTemptGoal`: only wild cats come for fish. The second field is
/// `selectedPlayer`, the player the cat has picked to approach unscared.
#[derive(Clone, Debug)]
struct CatTempt(super::goals::Tempt, Option<[i32; 4]>);
impl Goal for CatTempt {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.extra.tame && self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `CatTemptGoal` has no `canContinueToUse`: `TemptGoal`'s calls
        // `canUse()` again, so `!isTame()` is re-checked mid-tempt.
        if m.extra.tame {
            return false;
        }
        // CatTemptGoal.canScare: a selected player that is the tempter is not scared.
        let picked = self.1.is_some() && self.1 == cx.w.selected_player().map(|p| p.uuid);
        let scare = self.0.can_scare;
        self.0.can_scare = scare && !picked;
        let go = self.0.can_continue(m, cx);
        self.0.can_scare = scare;
        go
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        // Cat.tick: a wild cat being tempted begs every 100 ticks.
        if cx.base.tick_count.is_multiple_of(100)
            && let Some(sound) =
                super::ai::cat_sound(m, cx.synced.read(), cx.w.variant_tables(), "beg_for_food")
        {
            cx.events.push(MobEvent::SoundId(
                sound.to_owned(),
                m.center(cx.base).components(),
                1.0,
                1.0,
            ));
        }
        self.0.tick(m, cx);
        // CatTemptGoal.tick: pick the tempting player with a 1 in 600 chance a
        // tick while none is picked, else drop the pick with a 1 in 500 chance.
        if self.1.is_none() && m.random.next_int_bound(reduced(600)).unwrap_or(1) == 0 {
            self.1 = cx.w.selected_player().map(|p| p.uuid);
        } else if m.random.next_int_bound(reduced(500)).unwrap_or(1) == 0 {
            self.1 = None;
        }
    }
}
/// Whether the block at `p` carries `flag` ([`BlockTagFlags`]).
fn has_flag(w: &MobWorld, p: [i32; 3], flag: u16) -> bool {
    w.block_flag(p[0], p[1], p[2], flag)
}
fn empty_above(w: &MobWorld, p: [i32; 3]) -> bool {
    w.facts
        .get(w.world.block(p[0], p[1] + 1, p[2]))
        .name
        .as_ref()
        == "minecraft:air"
}
/// Whether `p` is the player that owns `m` (a cat without a recorded owner
/// belongs to whoever it sees).
pub(crate) fn is_owner_of(m: &Mob, p: &super::PlayerView) -> bool {
    m.extra.owner.is_none_or(|o| o == p.uuid)
}
/// `Cat.CatAvoidEntityGoal`: the player avoidance only while untamed.
#[derive(Clone, Debug)]
struct CatAvoid(super::goals::AvoidEntity);
impl Goal for CatAvoid {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.extra.tame && self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        !m.extra.tame && self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx)
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx)
    }
}
/// `Cat.CatRelaxOnOwnerGoal`: while the owner sleeps, the cat lies down beside
/// them, and may leave a morning gift when they wake up.
#[derive(Clone, Debug, Default)]
struct CatRelaxOnOwner {
    goal: Option<[i32; 3]>,
    on_bed_ticks: i32,
}
impl CatRelaxOnOwner {
    /// `spaceIsOccupied`: another cat lying or relaxing within two blocks.
    fn occupied(&self, base: &EntityBase, w: &MobWorld) -> bool {
        let Some(g) = self.goal else { return true };
        let area = Aabb::new(
            Vec3::new(
                f64::from(g[0]) - 2.0,
                f64::from(g[1]) - 2.0,
                f64::from(g[2]) - 2.0,
            ),
            Vec3::new(
                f64::from(g[0]) + 3.0,
                f64::from(g[1]) + 3.0,
                f64::from(g[2]) + 3.0,
            ),
        );
        w.others_near(area).any(|o| {
            o.species == Species::Cat
                && o.id != base.id.get()
                && o.lying
                && o.bounds.intersects(area)
        })
    }
    /// The owner's sleeping state, when this cat may relax on them: the
    /// player it sees has to be its owner (`Cat.getOwner`).
    fn sleeping_owner<'w>(m: &Mob, w: &'w MobWorld) -> Option<&'w super::PlayerView> {
        w.selected_player()
            .filter(|p| m.extra.tame && !m.extra.sitting && p.sleeping && is_owner_of(m, p))
    }
}
impl Goal for CatRelaxOnOwner {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let w = cx.w;
        let Some(p) = Self::sleeping_owner(m, w) else {
            return false;
        };
        if m.distance_sqr(cx.base, p.position) > 100.0 {
            return false;
        }
        let at = [
            p.position.x.floor() as i32,
            p.position.y.floor() as i32,
            p.position.z.floor() as i32,
        ];
        if !has_flag(w, at, BlockTagFlags::CATS_CAN_LIE_ON) {
            return false;
        }
        // The bed's foot: against `BedBlock.FACING`.
        let back = match w.prop(at[0], at[1], at[2], "facing") {
            Some("north") => [0, 0, 1],
            Some("south") => [0, 0, -1],
            Some("east") => [-1, 0, 0],
            Some("west") => [1, 0, 0],
            Some("up") => [0, -1, 0],
            Some("down") => [0, 1, 0],
            _ => [0, 0, 0],
        };
        self.goal = Some([at[0] + back[0], at[1] + back[1], at[2] + back[2]]);
        !self.occupied(cx.base, w)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        Self::sleeping_owner(m, cx.w).is_some()
            && self.goal.is_some()
            && !self.occupied(cx.base, cx.w)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(g) = self.goal {
            m.extra.sitting_pose = false;
            m.nav_move_to(
                cx.base,
                cx.synced.read(),
                cx.w,
                [f64::from(g[0]), f64::from(g[1]), f64::from(g[2])],
                1.1,
            );
        }
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.extra.flag = false;
        // The `gameplay/cat_waking_up_gift_chance` of the `day` timeline: 0.7
        // from tick 23667 of the day to tick 362 of the next, 0 in between.
        let day = cx.w.day_time.rem_euclid(24000);
        let chance =
            if cx.w.dimension_type.has_timeline("minecraft:day") && !(362..23667).contains(&day) {
                0.7
            } else {
                0.0
            };
        if cx
            .w
            .selected_player()
            .is_some_and(|p| is_owner_of(m, p) && p.sleep_timer >= 100)
            && m.random.next_float() < chance
        {
            give_morning_gift(m, cx);
        }
        self.on_bed_ticks = 0;
        set_relax_one(cx.synced, false);
        m.nav_stop();
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let (Some(p), Some(g)) = (cx.w.selected_player(), self.goal) else {
            return;
        };
        m.extra.sitting_pose = false;
        m.nav_move_to(
            cx.base,
            cx.synced.read(),
            cx.w,
            [f64::from(g[0]), f64::from(g[1]), f64::from(g[2])],
            1.1,
        );
        if m.distance_sqr(cx.base, p.position) < 2.5 {
            self.on_bed_ticks += 1;
            if self.on_bed_ticks > reduced(16) {
                m.extra.flag = true;
                set_relax_one(cx.synced, false);
            } else {
                m.look_at_speed(p.eye, 45.0, 45.0);
                set_relax_one(cx.synced, true);
            }
        } else {
            m.extra.flag = false;
        }
    }
}
/// `CatRelaxOnOwnerGoal.giveMorningGift`: hop to a spot within five blocks
/// (`randomTeleport`, avoiding `#dangerous_for_teleportation`) and drop a
/// `gameplay/cat_morning_gift` item at its feet.
fn give_morning_gift(m: &mut Mob, cx: &mut Cx) {
    let w = cx.w;
    let position = cx.base.position();
    let at = [
        position.x.floor() as i32,
        position.y.floor() as i32,
        position.z.floor() as i32,
    ];
    let x = at[0] + m.random.next_int_bound(11).unwrap_or(5) - 5;
    let y = at[1] + m.random.next_int_bound(5).unwrap_or(2) - 2;
    let z = at[2] + m.random.next_int_bound(11).unwrap_or(5) - 5;
    let tagged = |p: [i32; 3]| has_flag(w, p, BlockTagFlags::ENTITIES_CAN_TELEPORT_TO);
    let mut ground = y - 1;
    while ground > w.world.bottom_y() && !tagged([x, ground, z]) {
        ground -= 1;
    }
    if w.world.loaded(x, z) && ground > w.world.bottom_y() {
        let feet = f64::from(ground + 1);
        let half = f64::from(m.width()) / 2.0;
        let b = Aabb::new(
            Vec3::new(f64::from(x) - half, feet, f64::from(z) - half),
            Vec3::new(
                f64::from(x) + half,
                feet + f64::from(m.height()),
                f64::from(z) + half,
            ),
        );
        let dangerous = |p| has_flag(w, p, BlockTagFlags::DANGEROUS_FOR_TELEPORTATION);
        let in_box = |f: &dyn Fn([i32; 3]) -> bool| {
            (b.min(Axis::X).floor() as i32..=b.max(Axis::X).floor() as i32).any(|bx| {
                (b.min(Axis::Y).floor() as i32..=b.max(Axis::Y).floor() as i32).any(|by| {
                    (b.min(Axis::Z).floor() as i32..=b.max(Axis::Z).floor() as i32)
                        .any(|bz| f([bx, by, bz]))
                })
            })
        };
        let fluids = w.fluids(b, feet);
        if !dangerous([x, ground, z])
            && w.no_collision(b)
            && !(fluids.in_water || fluids.in_lava)
            && !in_box(&dangerous)
        {
            super::living::teleports::snap_to_with(
                m,
                cx.base,
                Vec3::new(f64::from(x), feet, f64::from(z)),
                w.section_writer.clone(),
            );
            cx.base.velocity = Vec3::ZERO;
        }
    }
    let yaw = m.body_yaw * (PI / 180.0);
    let position = cx.base.position();
    let here = [
        position.x.floor() - f64::from(yaw.msin()),
        position.y.floor(),
        position.z.floor() + f64::from(yaw.mcos()),
    ];
    cx.events.push(MobEvent::DropGift {
        table: "minecraft:gameplay/cat_morning_gift",
        at: here,
    });
}
/// `CatLieOnBlockGoal`: tame cats lie on beds and other warm blocks.
#[derive(Clone, Debug)]
struct CatLieOnBlock(super::goals::MoveToBlock);
fn can_lie_on(w: &MobWorld, p: [i32; 3]) -> bool {
    empty_above(w, p) && has_flag(w, p, BlockTagFlags::CATS_CAN_LIE_ON)
}
impl Goal for CatLieOnBlock {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.tame
            && !m.extra.sitting
            && !m.extra.flag
            && self.0.can_use(m, cx.base, cx.w, reduced(40), can_lie_on)
    }
    #[inline]
    fn can_continue(&mut self, _: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(cx.w, can_lie_on)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx.base, cx.synced.read(), cx.w);
        m.extra.sitting_pose = false;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.flag = false;
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx.base, cx.synced.read(), cx.w);
        m.extra.sitting_pose = false;
        m.extra.flag = self.0.reached;
    }
}
/// `CatSitOnBlockGoal`: unopened chests, lit furnaces and the foot of beds.
#[derive(Clone, Debug)]
struct CatSitOnBlock(super::goals::MoveToBlock);
fn can_sit_on(w: &MobWorld, p: [i32; 3]) -> bool {
    if !empty_above(w, p) || !has_flag(w, p, BlockTagFlags::CATS_CAN_SIT_ON) {
        return false;
    }
    let f = w.facts.get(w.world.block(p[0], p[1], p[2]));
    match f.name.as_ref() {
        // The lit state is the only light source a furnace has.
        "minecraft:furnace" => f.emission > 0,
        // `ChestBlockEntity.getOpenCount(level, pos) < 1`: players' openers
        // and the copper golems' own count.
        "minecraft:chest" => {
            let key = (p[0], p[1], p[2]);
            !w.lid_openers.contains_key(&key)
                && w.world.chest_openers.get(&key).is_none_or(|o| o.0 < 1)
        }
        // A bed's foot only (`BedBlock.PART != HEAD`).
        _ => w.prop(p[0], p[1], p[2], "part") != Some("head"),
    }
}
impl Goal for CatSitOnBlock {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.extra.tame || m.extra.sitting {
            return false;
        }
        // MoveToBlockGoal.canUse draws the next delay only once the last one
        // has run out.
        if self.0.next_start > 0 {
            self.0.next_start -= 1;
            return false;
        }
        let next = reduced(200 + m.random.next_int_bound(200).unwrap_or(0));
        self.0.can_use(m, cx.base, cx.w, next, can_sit_on)
    }
    #[inline]
    fn can_continue(&mut self, _: &mut Mob, cx: &mut Cx) -> bool {
        self.0.can_continue(cx.w, can_sit_on)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx.base, cx.synced.read(), cx.w);
        m.extra.sitting_pose = false;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.sitting_pose = false;
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx.base, cx.synced.read(), cx.w);
        m.extra.sitting_pose = self.0.reached;
    }
}
/// `OcelotAttackGoal`: stalk slowly, dash in, swipe every second.
#[derive(Clone, Debug)]
struct OcelotAttack {
    attack_time: i32,
}
impl Goal for OcelotAttack {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.ai.target.is_some()
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(t) = m.ai.target.and_then(|t| cx.w.target_info(t)) else {
            return false;
        };
        t.alive
            && m.distance_sqr(cx.base, t.position) <= 225.0
            && (!m.ai.nav.is_done() || m.ai.target.is_some())
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(who) = m.ai.target else {
            return;
        };
        let Some(t) = cx.w.target_info(who) else {
            return;
        };
        m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
        let reach = f64::from(m.width() * 2.0);
        let melee = reach * reach;
        let d2 = m.distance_sqr(cx.base, t.position);
        let speed = if d2 > melee && d2 < 16.0 {
            1.33
        } else if d2 < 225.0 {
            0.6
        } else {
            0.8
        };
        m.nav_move_to_entity(
            cx.base,
            cx.synced.read(),
            cx.w,
            [t.position.x, t.position.y, t.position.z],
            0,
            speed,
        );
        self.attack_time = (self.attack_time - 1).max(0);
        if d2 <= melee && self.attack_time <= 0 {
            self.attack_time = 20;
            super::ai::do_hurt_target(m, who, cx);
        }
    }
}
/// `Cat.tick`: lying and relaxing amounts and the purr.
pub fn cat_ai_step(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    cat_amounts(m, synced);
    if (m.extra.flag || relax_one(synced)) && base.tick_count.is_multiple_of(5) {
        let volume = 0.6 + 0.4 * (m.random.next_float() - m.random.next_float());
        if let Some(sound) = super::ai::cat_sound(m, synced, w.variant_tables(), "purr") {
            events.push(MobEvent::SoundId(
                sound.to_owned(),
                m.center(base).components(),
                volume,
                1.0,
            ));
        }
    }
}
/// The lying and relaxing amounts of `Cat.tick` (also a client's, from the
/// synched flags).
pub fn cat_amounts(m: &mut Mob, synced: MobSyncedRef<'_>) {
    let lying = m.extra.flag;
    let relaxing = relax_one(synced);
    let v = &mut m.anim.v;
    if lying {
        v[LIE] = (v[LIE] + 0.15).min(1.0);
        v[LIE_TAIL] = (v[LIE_TAIL] + 0.08).min(1.0);
    } else {
        v[LIE] = (v[LIE] - 0.22).max(0.0);
        v[LIE_TAIL] = (v[LIE_TAIL] - 0.13).max(0.0);
    }
    v[RELAX] = if relaxing {
        (v[RELAX] + 0.1).min(1.0)
    } else {
        (v[RELAX] - 0.13).max(0.0)
    };
}
/// `CatRenderer.extractRenderState`: resolves the mob's `RegistryRef<CatVariant>`
/// through the synced `minecraft:cat_variant` table. An absent entry yields an
/// empty key so the renderer draws the missing texture rather than a built-in
/// fallback.
pub fn cat_texture(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&super::variants::VariantTables>,
) -> String {
    let Some(variants) = variants else {
        return String::new();
    };
    let Some(r) = synced.species().and_then(|s| s.cat_variant()) else {
        return String::new();
    };
    let Some(entry) = variants.cat.get(r) else {
        return String::new();
    };
    entry.texture(m.is_baby()).to_owned()
}
/// `CatRenderer.setupRotations`: lying cats roll onto their side.
pub fn cat_rotations(m: &Mob, partial: f32) -> glam::Mat4 {
    let lie = m.anim.lerp(LIE, partial);
    if lie <= 0.0 {
        return glam::Mat4::IDENTITY;
    }
    let on_top = if m.extra.on_sleeper { 0.15 * lie } else { 0.0 };
    glam::Mat4::from_translation(glam::Vec3::new(0.4 * lie, 0.15 * lie, 0.1 * lie))
        * glam::Mat4::from_rotation_z(lie * 90.0 * DEG_TO_RAD)
        * glam::Mat4::from_translation(glam::Vec3::new(on_top, 0.0, 0.0))
}
/// `Cat.handleLieDown`'s `isLyingOnTopOfSleepingPlayer`: a lying cat with a
/// sleeping player within two blocks of its block (`sleepers` are their
/// bounding boxes).
pub fn cat_lying_on_sleeper(
    m: &mut Mob,
    base: &EntityBase,
    sleepers: &[sunrise_core::geometry::Aabb],
) {
    m.extra.on_sleeper = false;
    if !m.extra.flag {
        return;
    }
    let position = base.position();
    let (x, y, z) = (position.x.floor(), position.y.floor(), position.z.floor());
    let area = sunrise_core::geometry::Aabb::new(
        Vec3::new(x - 2.0, y - 2.0, z - 2.0),
        Vec3::new(x + 3.0, y + 3.0, z + 3.0),
    );
    m.extra.on_sleeper = sleepers.iter().any(|b| b.intersects(area));
}
/// `FelineRenderState` values the feline models read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Feline {
    pub crouching: bool,
    pub sprinting: bool,
    pub sitting: bool,
    pub lie_down: f32,
    pub lie_down_tail: f32,
    pub relax_one: f32,
}
/// `Cat.customServerAiStep` and `Ocelot.customServerAiStep`: crouch while
/// stalking (the move control's 0.6), sprint while dashing (1.33). Sprinting
/// adds `LivingEntity.SPEED_MODIFIER_SPRINTING` (`Mob::movement_speed`) to the
/// move control's tick that follows.
pub(crate) fn feline_server_ai_step(m: &mut Mob, synced: &mut MobSyncedWork) {
    let speed = m.ai.mov.has_wanted().then_some(m.ai.mov.speed_modifier);
    m.extra.pose = if speed == Some(0.6) {
        super::sync::CROUCHING
    } else {
        super::sync::STANDING
    };
    synced.set_sprinting(speed == Some(1.33));
}
/// `AdultFelineModel` / `BabyFelineModel.setupAnim` for cats and ocelots.
pub(crate) fn cat_anim(m: &Mob, synced: MobSyncedRef<'_>, s: &State, p: &mut Poses) {
    // FelineRenderState: Entity.isCrouching (the pose) and isSprinting.
    let st = Feline {
        crouching: m.extra.pose == super::sync::CROUCHING,
        sprinting: synced.sprinting(),
        sitting: cat_sitting(m),
        lie_down: m.anim.lerp(LIE, s.partial),
        lie_down_tail: m.anim.lerp(LIE_TAIL, s.partial),
        relax_one: m.anim.lerp(RELAX, s.partial),
    };
    feline(p, s, &st);
}
pub fn feline(p: &mut Poses, s: &State, st: &Feline) {
    let baby = s.baby;
    let age = if baby { 0.5 } else { 1.0 };
    let (crouching, sprinting, sitting) = (st.crouching, st.sprinting, st.sitting);
    let add = |p: &mut Poses, part: &str, x: f32, y: f32, z: f32| {
        let v = p.get(part);
        v[0] += x;
        v[1] += y;
        v[2] += z;
    };
    if crouching {
        add(p, "body", 0.0, age, 0.0);
        add(p, "head", 0.0, 2.0 * age, 0.0);
        add(p, "tail1", 0.0, age, 0.0);
        add(p, "tail2", 0.0, -4.0 * age, 2.0 * age);
        p.xrot("tail1", PI / 2.0);
        p.xrot("tail2", PI / 2.0);
    } else if sprinting {
        let y1 = p.get("tail1")[1];
        p.get("tail2")[1] = y1;
        add(p, "tail2", 0.0, 0.0, 2.0 * age);
        p.xrot("tail1", PI / 2.0);
        p.xrot("tail2", PI / 2.0);
    }
    p.xrot("head", s.x_rot * DEG_TO_RAD);
    p.yrot("head", s.y_rot * DEG_TO_RAD);
    let (pos, sp) = (s.pos, s.speed);
    if !sitting {
        if !baby {
            p.xrot("body", PI / 2.0);
        }
        if sprinting {
            p.xrot("left_hind_leg", (pos * 0.6662).mcos() * sp);
            p.xrot("right_hind_leg", (pos * 0.6662 + 0.3).mcos() * sp);
            p.xrot("left_front_leg", (pos * 0.6662 + PI + 0.3).mcos() * sp);
            p.xrot("right_front_leg", (pos * 0.6662 + PI).mcos() * sp);
            p.xrot("tail2", 1.727_876_1 + PI / 10.0 * pos.mcos() * sp);
        } else {
            p.xrot("left_hind_leg", (pos * 0.6662).mcos() * sp);
            p.xrot("right_hind_leg", (pos * 0.6662 + PI).mcos() * sp);
            p.xrot("left_front_leg", (pos * 0.6662 + PI).mcos() * sp);
            p.xrot("right_front_leg", (pos * 0.6662).mcos() * sp);
            let swing = if crouching { 0.471_238_94 } else { PI / 4.0 };
            p.xrot("tail2", 1.727_876_1 + swing * pos.mcos() * sp);
        }
    } else if baby {
        let x = p.get("body")[3] - 0.436_332_32;
        p.xrot("body", x);
        add(p, "body", 0.0, 1.25, 0.0);
        add(p, "head", 0.0, 0.0, 0.75);
        let t = p.get("tail1")[3] + 0.545_415_4;
        p.xrot("tail1", t);
        add(p, "tail1", 0.0, 4.0, -0.9);
        add(p, "left_hind_leg", 0.0, 0.0, -0.9);
        add(p, "right_hind_leg", 0.0, 0.0, -0.9);
    } else {
        p.xrot("body", PI / 4.0);
        add(p, "body", 0.0, -4.0 * age, 5.0 * age);
        add(p, "head", 0.0, -3.3 * age, age);
        add(p, "tail1", 0.0, 8.0 * age, -2.0 * age);
        add(p, "tail2", 0.0, 2.0 * age, -0.8 * age);
        p.xrot("tail1", 1.727_876_1);
        p.xrot("tail2", 2.670_354);
        p.xrot("left_front_leg", -PI / 20.0);
        add(p, "left_front_leg", 0.0, 2.0 * age, -2.0 * age);
        p.xrot("right_front_leg", -PI / 20.0);
        add(p, "right_front_leg", 0.0, 2.0 * age, -2.0 * age);
        p.xrot("left_hind_leg", -PI / 2.0);
        add(p, "left_hind_leg", 0.0, 3.0 * age, -4.0 * age);
        p.xrot("right_hind_leg", -PI / 2.0);
        add(p, "right_hind_leg", 0.0, 3.0 * age, -4.0 * age);
    }
    let lie = st.lie_down;
    let lie_tail = st.lie_down_tail;
    if lie > 0.0 && baby {
        add(p, "body", 1.0, 0.0, 0.0);
        let hx = p.get("head")[3];
        p.xrot("head", mth::rot_lerp_f32(lie, hx, PI / 18.0));
        let hz = p.get("head")[5];
        p.zrot("head", mth::rot_lerp_f32(lie, hz, -PI * 5.0 / 12.0));
        add(p, "head", 1.5, 0.75, -0.5);
        p.xrot("right_front_leg", -PI / 4.0);
        add(p, "right_front_leg", 3.5, -0.5, 0.0);
        p.xrot("left_front_leg", -PI / 2.0);
        add(p, "left_front_leg", 1.5, -1.0, -2.0);
        p.xrot("right_hind_leg", PI * 2.0 / 9.0);
        p.yrot("right_hind_leg", PI / 9.0);
        p.zrot("right_hind_leg", -PI / 9.0);
        add(p, "right_hind_leg", 2.5, -0.25, 0.5);
        add(p, "left_hind_leg", 1.5, 0.0, -1.0);
        let t = p.get("tail1");
        let (tx, ty, tz) = (t[3], t[4], t[5]);
        p.xrot("tail1", tx + mth::rot_lerp_f32(lie_tail, tx, -PI / 6.0));
        p.yrot("tail1", ty + mth::rot_lerp_f32(lie_tail, ty, 0.0));
        p.zrot("tail1", tz + mth::rot_lerp_f32(lie_tail, tz, -PI / 18.0));
        add(p, "tail1", 1.0, 0.5, -0.25);
    } else if lie > 0.0 {
        let (hz, hy) = (p.get("head")[5], p.get("head")[4]);
        p.zrot("head", mth::rot_lerp_f32(lie, hz, -1.270_796_3));
        p.yrot("head", mth::rot_lerp_f32(lie, hy, 1.270_796_3));
        p.xrot("left_front_leg", -1.270_796_3);
        p.xrot("right_front_leg", -0.470_796_35);
        p.zrot("right_front_leg", -0.2);
        add(p, "right_front_leg", age, 0.0, 0.0);
        p.xrot("left_hind_leg", -0.4);
        p.xrot("right_hind_leg", 0.5);
        p.zrot("right_hind_leg", -0.5);
        add(p, "right_hind_leg", 0.8 * age, 2.0 * age, 0.0);
        let (t1, t2) = (p.get("tail1")[3], p.get("tail2")[3]);
        p.xrot("tail1", mth::rot_lerp_f32(lie_tail, t1, 0.8));
        p.xrot("tail2", mth::rot_lerp_f32(lie_tail, t2, -0.4));
    }
    let relax = st.relax_one;
    if relax > 0.0 {
        let hx = p.get("head")[3];
        p.xrot("head", mth::rot_lerp_f32(relax, hx, -0.581_776_44));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{Damage, sensor_scan_tests::kind};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    /// The owner (entity 10) and the victim (entity 11) are players of the given name, on no team without one.
    struct TeamedPlayers(Option<&'static str>);
    impl crate::mobs::ActorTeams for TeamedPlayers {
        fn acting_player_name(&self) -> &str {
            ""
        }
        fn player_name(&self, id: u32) -> Option<&str> {
            self.0.filter(|_| matches!(id, 10 | 11))
        }
        fn entity_uuid(&self, _id: u32) -> Option<[i32; 4]> {
            None
        }
        fn tame_owner(&self, _id: u32) -> Option<[i32; 4]> {
            None
        }
        fn holder_by_uuid(&self, _uuid: [i32; 4]) -> Option<crate::mobs::teams::TeamHolder<'_>> {
            None
        }
    }

    /// The cat bed check answers the same through the grid as by a full scan.
    #[test]
    #[ignore = "daily"]
    fn cat_bed_check_matches_the_full_scan() {
        use crate::mobs::{Seen, seen_grid::SeenGrid, world::with_test_world};
        let mut cat = kind();
        let k = Arc::make_mut(&mut cat);
        k.id = "minecraft:cat".into();
        k.species = Species::Cat;
        // Cats on a 1.5-block lattice; every fourth one lies down.
        let mobs: Vec<crate::mobs::TestMob> = (0..200u32)
            .map(|i| {
                let at = Vec3::new(f64::from(i % 20) * 1.5, 64.0, f64::from(i / 20) * 1.5);
                let mut m = crate::mobs::TestMob::new(i + 1, cat.clone(), at, 0.0);
                m.extra.flag = i % 4 == 0;
                m
            })
            .collect();
        let seen: Vec<Seen> = mobs
            .iter()
            .map(|m| {
                m.seen(
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                )
            })
            .collect();
        let grid = SeenGrid::new(seen.iter().map(|s| s.bounds));
        assert!(
            with_test_world(&seen, |w, _| {
                let indexed = MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    others_grid: Some(&grid),
                    ..w.clone()
                };
                let (mut hits, mut misses) = (0, 0);
                for bed in [[0, 64, 0], [5, 64, 5], [12, 64, 9], [28, 64, 20]] {
                    let relax = CatRelaxOnOwner {
                        goal: Some(bed),
                        on_bed_ticks: 0,
                    };
                    for me in &mobs {
                        let scan = relax.occupied(&me.base, w);
                        assert_eq!(relax.occupied(&me.base, &indexed), scan);
                        if scan {
                            hits += 1;
                        } else {
                            misses += 1;
                        }
                    }
                }
                assert!(hits > 0 && misses > 0);
            }),
            "vanilla data is missing"
        );
    }
    /// Wolf.tick: a shake starting posts ENTITY_ACTION with its sound, on the server only.
    #[test]
    fn a_shake_posts_entity_action_on_the_server() {
        let shaking_wolf = || {
            let mut kind = kind();
            let k = Arc::make_mut(&mut kind);
            k.id = "minecraft:wolf".into();
            k.species = Species::Wolf;
            let mut m = crate::mobs::TestMob::new(1, kind, Vec3::ZERO, 0.0);
            m.extra.counter2 = 1;
            m
        };
        let action = |events: &[MobEvent]| {
            events.iter().any(|e| {
                matches!(e, MobEvent::GameEvent { event, source: 1, .. }
                    if *event == "minecraft:entity_action")
            })
        };
        let mut events = Vec::new();
        let mut wolf = shaking_wolf();
        shake_tick(&mut wolf.mob, &wolf.base, false, true, &mut events);
        assert!(action(&events), "the server's wolf posts entity_action");
        let mut events = Vec::new();
        let mut wolf = shaking_wolf();
        shake_tick(&mut wolf.mob, &wolf.base, false, false, &mut events);
        assert!(!action(&events), "a client's copy posts nothing");
    }

    /// Cat.defineSynchedData: DATA_VARIANT_ID defaults to CatVariants.BLACK.
    #[test]
    fn a_newly_registered_cat_defaults_to_black_variant() {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:cat".into();
        k.species = Species::Cat;
        let m = Mob::new(kind, 0.0);
        let table = super::super::variants::VariantTable::from_entries(vec![
            (
                ("minecraft".into(), "tabby".into()),
                super::super::variants::CatVariant {
                    asset_id: "minecraft:entity/cat/cat_tabby".into(),
                    baby_asset_id: "minecraft:entity/cat/cat_tabby_baby".into(),
                    spawn_conditions: Vec::new(),
                },
            ),
            (
                ("minecraft".into(), "black".into()),
                super::super::variants::CatVariant {
                    asset_id: "minecraft:entity/cat/cat_black".into(),
                    baby_asset_id: "minecraft:entity/cat/cat_black_baby".into(),
                    spawn_conditions: Vec::new(),
                },
            ),
        ]);
        let tables = super::super::variants::VariantTables {
            cat: table,
            ..Default::default()
        };
        let synced = MobSyncedWork::for_mob(&m, Some(&tables));
        let r = synced
            .species()
            .and_then(|s| s.cat_variant())
            .expect("default black variant");
        assert_eq!(tables.cat.id(r), Some("minecraft:black"));
    }

    /// `TamableAnimal.unableToMoveToOwner` (#12939): a pet on a lead, with lead
    /// data still to be found, or riding something neither follows nor
    /// teleports to its owner.
    #[test]
    #[ignore = "daily"]
    fn a_leashed_or_riding_pet_stays_put() {
        let ran = crate::mobs::world::with_test_world(&[], |w, _| {
            let mut m = wolf();
            set_tame(&mut m.mob, &mut m.synced, true);
            assert!(!unable_to_move_to_owner(&m, w), "a free pet follows");
            m.extra.leash = Some(super::super::leash::Holder::Knot([0, 64, 3]));
            assert!(unable_to_move_to_owner(&m, w), "tied to a fence");
            m.extra.leash = None;
            m.extra.passenger = true;
            assert!(unable_to_move_to_owner(&m, w), "in a boat");
            m.extra.passenger = false;
            m.extra.sitting = true;
            assert!(unable_to_move_to_owner(&m, w), "ordered to sit");
        });
        if !ran {
            eprintln!("skipped: no extracted vanilla data");
        }
    }
    /// `SitWhenOrderedToGoal.start` only stops and sits: a wolf begging for the
    /// bone its owner holds keeps its head tilt (`BegGoal` owns it).
    #[test]
    #[ignore = "daily"]
    fn sitting_down_keeps_a_wolfs_begging_tilt() {
        let ran = crate::mobs::world::with_test_world(&[], |w, _| {
            let mut fixture = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut m = wolf();
            set_tame(&mut m.mob, &mut m.synced, true);
            m.extra.flag = true;
            m.extra.sitting = true;
            let mut cx = Cx {
                base: &mut m.base,
                synced: &mut m.synced,
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            SitWhenOrdered.start(&mut m.mob, &mut cx);
            assert!(m.extra.flag, "the begging tilt is BegGoal's to end");
        });
        if !ran {
            eprintln!("skipped: no extracted vanilla data");
        }
    }

    const WHITE: u32 = 0xFFFF_FFFF;

    fn cat() -> crate::mobs::TestMob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:cat".into();
        k.species = Species::Cat;
        crate::mobs::TestMob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
    }
    /// `Wolf.getSoundSet` always has a bound variant; with no sound variant table there is no
    /// sound to play, and no built-in one stands in.
    #[test]
    fn a_wolf_with_no_sound_variant_table_makes_no_ambient_sound() {
        let mut m = wolf();
        let mut events = Vec::new();
        super::super::ai::play_wolf_ambient(
            &mut m.mob,
            &m.base,
            m.synced.read(),
            None,
            &mut events,
        );
        assert!(events.is_empty());
    }
    /// `Cat.getSoundSet`: likewise for a cat's ambient sound, tame or wild.
    #[test]
    fn a_cat_with_no_sound_variant_table_makes_no_ambient_sound() {
        let mut events = Vec::new();
        for tame in [false, true] {
            let mut m = cat();
            m.extra.tame = tame;
            super::super::ai::play_cat_ambient(
                &mut m.mob,
                &m.base,
                m.synced.read(),
                None,
                &mut events,
            );
        }
        assert!(events.is_empty());
    }
    #[test]
    fn a_cat_lying_near_a_sleeper_lies_on_top_of_them() {
        use sunrise_core::geometry::Aabb;
        let sleeper = Aabb::new(Vec3::new(2.4, 64.0, 0.4), Vec3::new(2.6, 64.2, 0.6));
        let far = Aabb::new(Vec3::new(5.4, 64.0, 0.4), Vec3::new(5.6, 64.2, 0.6));
        let mut m = cat();
        m.anim.v[LIE] = 1.0;
        m.extra.flag = true;
        cat_lying_on_sleeper(&mut m.mob, &m.base, &[far]);
        assert!(!m.extra.on_sleeper);
        cat_lying_on_sleeper(&mut m.mob, &m.base, &[far, sleeper]);
        assert!(m.extra.on_sleeper);
        let on_top = cat_rotations(&m, 1.0);
        // The extra `translate(0.15 * lie, 0, 0)` after the roll.
        m.extra.on_sleeper = false;
        let plain = cat_rotations(&m, 1.0);
        assert_ne!(on_top, plain);
        assert!((on_top.w_axis.y - plain.w_axis.y - 0.15).abs() < 1.0e-4);
        // Not lying: nothing to lie on.
        m.extra.flag = false;
        cat_lying_on_sleeper(&mut m.mob, &m.base, &[sleeper]);
        assert!(!m.extra.on_sleeper);
    }
    fn wolf() -> crate::mobs::TestMob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:wolf".into();
        k.species = Species::Wolf;
        k.width = 0.6;
        k.height = 0.85;
        let mut m = crate::mobs::TestMob::new(1, kind, Vec3::ZERO, 0.0);
        m.base.flags.insert(BaseFlags::ON_GROUND);
        m
    }
    /// `Wolf.die`: the wet flag, the shake counter and both shake animations
    /// are cleared before any loot is rolled. The death runs
    /// `drops::death_state` first, so the reset has to be asked there, not
    /// only exist.
    #[test]
    fn a_wolf_that_dies_mid_shake_is_dry_and_still() {
        let mut m = wolf();
        // Soaked, and shaking it off: the tick sets the wet flag and entity
        // event 8 starts the shake, which counts up 0.05 a tick.
        m.extra.flag2 = true;
        entity_event(&mut m, 8);
        m.anim.v[SHAKE] = 0.9;
        m.anim.vo[SHAKE] = 0.85;
        crate::mobs::drops::death_state(&mut m);
        assert!(!m.extra.flag2, "a dead wolf is not wet");
        assert_eq!(m.extra.counter2, 0, "a dead wolf is not shaking");
        assert_eq!(m.anim.v[SHAKE], 0.0, "shakeAnim");
        assert_eq!(m.anim.vo[SHAKE], 0.0, "shakeAnimO");
    }
    fn entity_events(events: &[MobEvent]) -> Vec<i8> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::EntityEvent { event, .. } => Some(*event),
                _ => None,
            })
            .collect()
    }

    /// A wolf of a server (the default single player's server thread, a LAN
    /// guest): `Wolf.tick` makes it wet in water on the client too, which
    /// `getWetShade` darkens; entity event 8 starts the shake, which the
    /// client runs to the end, splashing, and then the wolf is dry (#2885).
    #[test]
    fn a_wolf_of_a_server_darkens_in_water_and_shakes_dry_on_its_event() {
        let mut m = wolf();
        let mut events = Vec::new();
        m.base.flags.set(BaseFlags::IN_WATER, true);
        client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
        // 0.75 of the colour: 191.
        assert_eq!(tint(&m, 1.0), 0xFFBF_BFBF, "wet in water");
        m.base.flags.set(BaseFlags::IN_WATER, false);
        client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
        assert_eq!(tint(&m, 1.0), 0xFFBF_BFBF, "still wet before it shakes");
        assert_eq!(m.anim.v[SHAKE], 0.0);
        // Rain wets it as well.
        let mut dry = wolf();
        client_tick(
            &mut dry.mob,
            &dry.base,
            dry.synced.read(),
            true,
            &mut events,
        );
        assert_ne!(tint(&dry, 1.0), WHITE, "wet in the rain");

        crate::mobs::sync::entity_event(&mut m.mob, &m.base, 8);
        let mut ticks = 0;
        while m.extra.flag2 && ticks < 100 {
            client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
            ticks += 1;
            if ticks == 1 {
                assert!((m.anim.v[SHAKE] - 0.05).abs() < 1e-6);
                assert_eq!(m.anim.vo[SHAKE], 0.0);
            }
        }
        // shakeAnimO reaches 2 on the 41st tick.
        assert!((41..=42).contains(&ticks), "shook for {ticks} ticks");
        assert_eq!(tint(&m, 1.0), WHITE, "dry after the shake");
        assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, MobEvent::ParticleAt { kind: "splash", .. })),
            "the client draws the splashes"
        );
        assert!(
            !events.iter().any(|e| matches!(e, MobEvent::Sound(..))),
            "the shake sound is the server's"
        );
    }

    /// `Wolf.handleEntityEvent(56)`: back in the water, the server cancels
    /// the shake; the wolf stays wet. A client does not cancel on its own.
    #[test]
    fn a_wolf_of_a_server_stops_shaking_on_its_cancel_event() {
        let mut m = wolf();
        let mut events = Vec::new();
        m.base.flags.set(BaseFlags::IN_WATER, true);
        client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
        m.base.flags.set(BaseFlags::IN_WATER, false);
        crate::mobs::sync::entity_event(&mut m.mob, &m.base, 8);
        for _ in 0..10 {
            client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
        }
        assert!(m.anim.v[SHAKE] > 0.4);
        m.base.flags.set(BaseFlags::IN_WATER, true);
        client_tick(&mut m.mob, &m.base, m.synced.read(), false, &mut events);
        assert!(m.extra.counter2 > 0, "only the server cancels");
        crate::mobs::sync::entity_event(&mut m.mob, &m.base, 56);
        assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
        assert_ne!(tint(&m, 1.0), WHITE, "still wet");
    }

    /// `Wolf.aiStep` broadcasts entity event 8 when a wet wolf standing on
    /// the ground starts shaking, and `Wolf.tick` event 56 when water or rain
    /// cancels it: the clients' only way to know.
    #[test]
    fn a_server_tells_the_clients_when_a_wolf_shakes() {
        let mut m = wolf();
        let mut events = Vec::new();
        server_shake(&mut m.mob, &m.base, true, &mut events);
        assert!(m.extra.flag2);
        // Out of the water: it starts and makes its sound in the same tick.
        server_shake(&mut m.mob, &m.base, false, &mut events);
        assert_eq!(entity_events(&events), [8]);
        assert!(m.extra.counter2 > 0);
        assert!((m.anim.v[SHAKE] - 0.05).abs() < 1e-6);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, MobEvent::Sound("entity.wolf.shake", ..)))
        );
        server_shake(&mut m.mob, &m.base, true, &mut events);
        assert_eq!(entity_events(&events), [8, 56]);
        assert_eq!((m.extra.counter2, m.anim.v[SHAKE]), (0, 0.0));
        assert!(m.extra.flag2, "still wet");
    }

    /// A tame mob of a species, told to sit.
    fn sitting(species: Species, name: &str, id: u32) -> crate::mobs::TestMob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = name.into();
        k.species = species;
        k.max_health = 20.0;
        let mut m = crate::mobs::TestMob::new(id, kind, Vec3::new(0.0, 64.0, 0.0), 0.0);
        m.extra.tame = true;
        m.extra.sitting = true;
        m
    }

    #[test]
    fn a_hit_stands_a_sitting_wolf_or_parrot_up() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // Wolf.hurtServer and Parrot.hurtServer call setOrderedToSit(false)
        // before LivingEntity.hurtServer.
        for (species, name) in [
            (Species::Wolf, "minecraft:wolf"),
            (Species::Parrot, "minecraft:parrot"),
        ] {
            let mut m = sitting(species, name, 1);
            assert!(m.damage(level, 1.0, Damage::player([0.0, 64.0, 1.0])));
            assert!(!m.extra.sitting, "{name} still sits after a hit");
            // A weaker hit inside the hurt frames deals nothing, but it
            // reached hurtServer, so it still stands the mob up.
            m.extra.sitting = true;
            assert!(!m.damage(level, 0.5, Damage::player([0.0, 64.0, 1.0])));
            assert!(!m.extra.sitting, "{name} still sits after a blocked hit");
        }
    }

    #[test]
    fn a_hit_leaves_a_sitting_cat_sitting() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // Cat has no hurtServer override: a hit does not stand it up.
        let mut m = sitting(Species::Cat, "minecraft:cat", 1);
        assert!(m.damage(level, 1.0, Damage::player([0.0, 64.0, 1.0])));
        assert!(m.extra.sitting);
    }

    /// `Cat.canMate` and `Wolf.canMate`: the seeker only has to be tamed, so a
    /// mob ordered to sit still goes looking for a mate. Only a wolf's
    /// *partner* is refused while it sits (`wolf.isInSittingPose()`), which is
    /// the one sitting check vanilla makes.
    #[test]
    #[ignore = "daily"]
    fn a_sitting_tame_mob_still_looks_for_a_mate() {
        use crate::mobs::goals::{Breed, Cx, Goal};
        use crate::mobs::world::with_test_world;
        let named = |species, name: &str, id: u32, sat: bool| {
            let mut m = sitting(species, name, id);
            m.extra.in_love = 600;
            // Ordered to sit on the ground, so also in the pose the partner
            // check reads.
            m.extra.sitting = sat;
            m.extra.sitting_pose = sat;
            m
        };
        for (species, name, seeker_sat, partner_sat, breeds) in [
            // A tamed cat pairs with a tamed cat, sitting or not.
            (Species::Cat, "minecraft:cat", true, true, true),
            (Species::Cat, "minecraft:cat", true, false, true),
            // A wolf pairs unless the wolf it would take is sitting.
            (Species::Wolf, "minecraft:wolf", true, false, true),
            (Species::Wolf, "minecraft:wolf", true, true, false),
            (Species::Wolf, "minecraft:wolf", false, true, false),
        ] {
            let mut seeker = named(species, name, 1, seeker_sat);
            let partner = named(species, name, 2, partner_sat);
            let seen = [partner.seen(
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )];
            assert!(
                with_test_world(&seen, |w, _| {
                    let mut events = Vec::new();
                    let mut test_level = crate::health::TestLevel::new(0);
                    let level = &mut test_level.level();
                    let mut cx = Cx {
                        base: &mut seeker.base,
                        synced: &mut seeker.synced,
                        w,
                        level,
                        events: &mut events,
                    };
                    let mut goal = Breed::new(1.0);
                    assert_eq!(
                        goal.can_use(&mut seeker.mob, &mut cx),
                        breeds,
                        "{name}: seeker sits {seeker_sat}, partner sits {partner_sat}"
                    );
                }),
                "vanilla data is missing"
            );
        }
    }

    /// `BegGoal` finds its player with `TargetingConditions.forNonCombat()`,
    /// which never picks a spectator or a dead player.
    #[test]
    #[ignore = "daily"]
    fn a_spectator_holding_a_bone_does_not_make_a_wolf_beg() {
        use crate::mobs::goals::Cx;
        use crate::mobs::world::{test_player, with_test_world};
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for spectator in [false, true] {
                let mut world = w.clone();
                let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
                p.main_hand = Some("minecraft:bone".into());
                p.spectator = spectator;
                world.player = Some(p);
                let mut kind = (*kind()).clone();
                kind.species = Species::Wolf;
                let mut t =
                    crate::mobs::TestMob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
                let crate::mobs::TestMob {
                    mob: m,
                    base,
                    synced,
                } = &mut t;
                m.ai.goals.add(
                    1,
                    super::Beg {
                        food: Arc::from(vec!["minecraft:bone".to_string()]),
                        ticks: 0,
                    },
                );
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base,
                    synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(m, &mut cx);
                outcomes.push(goals.is_running("Beg"));
                m.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a survival player's bone makes it beg; a spectator's does not"
        );
    }
    /// `OwnerHurtByTargetGoal.canUse` runs the owner's attacker through
    /// `TargetingConditions.forCombat()`, whose `test` starts with
    /// `canBeSeenByAnyone`: a dead attacker is not avenged.
    #[test]
    #[ignore = "daily"]
    fn a_pet_does_not_avenge_its_owner_on_a_dead_attacker() {
        use crate::health::TestLevel;
        use crate::mobs::goals::Cx;
        use crate::mobs::world::{test_player, with_test_world};
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for alive in [true, false] {
                let mut world = w.clone();
                let p = test_player(Vec3::new(1.5, 64.0, 0.5));
                world.player = Some(p.clone());
                let mut wolf_kind = (*kind()).clone();
                wolf_kind.species = Species::Wolf;
                let mut wolf = crate::mobs::TestMob::new(
                    1,
                    Arc::new(wolf_kind),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                let crate::mobs::TestMob {
                    mob: wolf,
                    base,
                    synced,
                } = &mut wolf;
                wolf.extra.tame = true;
                wolf.extra.owner = Some(p.uuid);
                let mut attacker_kind = (*kind()).clone();
                attacker_kind.species = Species::Zombie;
                let mut attacker = crate::mobs::TestMob::new(
                    2,
                    Arc::new(attacker_kind),
                    Vec3::new(2.5, 64.0, 0.5),
                    0.0,
                );
                if !alive {
                    attacker.synced.set_health(0.0);
                }
                let seen = [attacker.seen(
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                )];
                let world = crate::mobs::MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    others: &seen,
                    ..world
                };
                let mut p = p;
                p.hurt_by = Some((Who::Mob(2), 5));
                let world = crate::mobs::MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    player: Some(p),
                    ..world
                };
                wolf.ai.targets.add(1, OwnerHurtBy);
                let mut lr = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base,
                    synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut wolf.ai.targets);
                goals.tick(wolf, &mut cx);
                outcomes.push(goals.is_running("OwnerHurtBy"));
                wolf.ai.targets = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "an alive attacker is avenged; a dead one is not"
        );
    }
    /// The mob tick builds the level's player views for a wolf only when its owner hurt or
    /// was hurt by a player since the goal last started, not for a stale mob id or a
    /// consumed hit, and for a pet whose owner is a player other than the one it sees.
    #[test]
    fn a_pet_reads_other_players_only_when_its_owner_goals_need_them() {
        use crate::mobs::world::test_player;
        const VICTIM: u32 = 11;
        const DEAD_MOB: u32 = 40;
        let mut wolf_kind = (*kind()).clone();
        wolf_kind.species = Species::Wolf;
        let mut wolf = Mob::new(Arc::new(wolf_kind), 0.0);
        wolf.extra.tame = true;
        wolf.extra.owner = Some([0, 0, 0, 10]);
        let mut owner = test_player(Vec3::new(1.5, 64.0, 0.5));
        owner.uuid = [0, 0, 0, 10];
        let mut bystander = test_player(Vec3::new(0.5, 64.0, 1.5));
        bystander.uuid = [0, 0, 0, 12];
        let is_player = |id| id == VICTIM;
        let reads = |wolf: &Mob, seen: &PlayerView, others: &[&PlayerView]| {
            reads_another_player(wolf, Some(seen), others.iter().copied(), is_player)
        };
        assert!(!reads(&wolf, &owner, &[]), "no hit");
        owner.last_hurt = Some((DEAD_MOB, 7));
        assert!(!reads(&wolf, &owner, &[]), "a mob id, stale or not");
        owner.last_hurt = Some((VICTIM, 7));
        assert!(reads(&wolf, &owner, &[]), "a player victim");
        wolf.ai.owner_hurt_timestamp = 7;
        assert!(!reads(&wolf, &owner, &[]), "a hit the goal consumed");
        owner.last_hurt = None;
        owner.hurt_by = Some((Who::Mob(DEAD_MOB), 7));
        assert!(!reads(&wolf, &owner, &[]), "a mob attacker");
        owner.hurt_by = Some((Who::Mob(VICTIM), 7));
        assert!(reads(&wolf, &owner, &[]), "a player attacker");
        wolf.ai.owner_hurt_by_timestamp = 7;
        assert!(!reads(&wolf, &owner, &[]), "a hit the goal consumed");
        assert!(reads(&wolf, &bystander, &[&owner]), "the owner elsewhere");
        assert!(!reads(&wolf, &bystander, &[]), "the owner absent");
    }
    /// `OwnerHurtTargetGoal` targets the owner's `getLastHurtMob` when that is another
    /// player, as `Wolf.wantsToAttack` allows it through `ServerPlayer.canHarmPlayer`:
    /// with the `pvp` game rule on, also while the tick sees a bystander rather than the
    /// owner (`getOwner` by identity); not with `pvp` off, nor when the victim is on the
    /// owner's team, with friendly fire off or on: the un-teamed pet's `getTeam` is its
    /// owner's, and `TargetingConditions` refuses an ally.
    #[test]
    #[ignore = "daily"]
    fn a_pet_targets_the_player_its_owner_hurt_when_pvp_allows_it() {
        use crate::health::TestLevel;
        use crate::mobs::goals::Cx;
        use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
        use crate::mobs::world::{test_player, with_test_world};
        use crate::scoreboard::Scoreboard;
        const OWNER: u32 = 10;
        const VICTIM: u32 = 11;
        const BYSTANDER: u32 = 12;
        let mut board = Scoreboard::default();
        board.add_team("no_friendly_fire").allow_friendly_fire = false;
        board.add_team("friendly_fire").allow_friendly_fire = true;
        board.add_to_team("a", "no_friendly_fire");
        board.add_to_team("b", "friendly_fire");
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for (pvp, seen, team) in [
                (true, OWNER, None),
                (true, BYSTANDER, None),
                (false, OWNER, None),
                (true, OWNER, Some("a")),
                (true, OWNER, Some("b")),
            ] {
                let player = |id: u32, x: f64| {
                    let mut view = test_player(Vec3::new(x, 64.0, 0.5));
                    view.uuid = [0, 0, 0, id as i32];
                    TickPlayer {
                        entity_id: id,
                        connection: (id != OWNER).then_some(id),
                        view,
                    }
                };
                let mut owner = player(OWNER, 1.5);
                owner.view.last_hurt = Some((VICTIM, 7));
                let players = vec![owner, player(VICTIM, 6.5), player(BYSTANDER, 0.5)];
                let seen_view = players.iter().find(|p| p.entity_id == seen).unwrap();
                let (view, uuid) = (seen_view.view.clone(), seen_view.view.uuid);
                let selection = PlayerSelection::new(players, Some(seen)).unwrap();
                let actors = TeamedPlayers(team);
                let world = crate::mobs::MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    player: Some(view),
                    player_identity: Some((uuid, seen)),
                    player_selection: Some(&selection),
                    teams: crate::mobs::TeamsView::new(&board, &actors),
                    pvp,
                    ..w.clone()
                };
                let mut wolf_kind = (*kind()).clone();
                wolf_kind.species = Species::Wolf;
                let mut wolf = crate::mobs::TestMob::new(
                    1,
                    Arc::new(wolf_kind),
                    Vec3::new(0.5, 64.0, 2.5),
                    0.0,
                );
                let crate::mobs::TestMob {
                    mob: wolf,
                    base,
                    synced,
                } = &mut wolf;
                wolf.extra.tame = true;
                wolf.extra.owner = Some([0, 0, 0, OWNER as i32]);
                wolf.ai.targets.add(2, OwnerHurt { victim: None });
                let mut lr = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base,
                    synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut wolf.ai.targets);
                goals.tick(wolf, &mut cx);
                outcomes.push((
                    goals.is_running("OwnerHurt"),
                    wolf.ai.target,
                    selection.selected().map(|p| p.entity_id),
                ));
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![
                (true, Some(Who::Player), Some(VICTIM)),
                (true, Some(Who::Player), Some(VICTIM)),
                (false, None, Some(OWNER)),
                (false, None, Some(OWNER)),
                (false, None, Some(OWNER)),
            ],
            "pvp on: the victim, seen from the owner or a bystander; pvp off or allies: none"
        );
    }
    /// `OwnerHurtByTargetGoal` attacks the player whose hit the owner took, as
    /// `Wolf.wantsToAttack` allows them through `ServerPlayer.canHarmPlayer`: with the
    /// `pvp` game rule on, also while the tick sees a bystander rather than the owner;
    /// not with `pvp` off, nor when attacker and owner share a team, with friendly fire
    /// off or on, since `TargetingConditions` refuses an ally.
    #[test]
    #[ignore = "daily"]
    fn a_pet_avenges_its_owner_on_a_player_when_pvp_allows_it() {
        use crate::health::TestLevel;
        use crate::mobs::goals::Cx;
        use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
        use crate::mobs::world::{test_player, with_test_world};
        use crate::scoreboard::Scoreboard;
        const OWNER: u32 = 10;
        const VICTIM: u32 = 11;
        const BYSTANDER: u32 = 12;
        let mut board = Scoreboard::default();
        board.add_team("no_friendly_fire").allow_friendly_fire = false;
        board.add_team("friendly_fire").allow_friendly_fire = true;
        board.add_to_team("a", "no_friendly_fire");
        board.add_to_team("b", "friendly_fire");
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for (pvp, seen, team) in [
                (true, OWNER, None),
                (true, BYSTANDER, None),
                (false, OWNER, None),
                (true, OWNER, Some("a")),
                (true, OWNER, Some("b")),
            ] {
                let player = |id: u32, x: f64| {
                    let mut view = test_player(Vec3::new(x, 64.0, 0.5));
                    view.uuid = [0, 0, 0, id as i32];
                    TickPlayer {
                        entity_id: id,
                        connection: (id != OWNER).then_some(id),
                        view,
                    }
                };
                let mut owner = player(OWNER, 1.5);
                owner.view.hurt_by = Some((Who::Mob(VICTIM), 7));
                let players = vec![owner, player(VICTIM, 6.5), player(BYSTANDER, 0.5)];
                let seen_view = players.iter().find(|p| p.entity_id == seen).unwrap();
                let (view, uuid) = (seen_view.view.clone(), seen_view.view.uuid);
                let selection = PlayerSelection::new(players, Some(seen)).unwrap();
                let actors = TeamedPlayers(team);
                let world = crate::mobs::MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    player: Some(view),
                    player_identity: Some((uuid, seen)),
                    player_selection: Some(&selection),
                    teams: crate::mobs::TeamsView::new(&board, &actors),
                    pvp,
                    ..w.clone()
                };
                let mut wolf_kind = (*kind()).clone();
                wolf_kind.species = Species::Wolf;
                let mut wolf = crate::mobs::TestMob::new(
                    1,
                    Arc::new(wolf_kind),
                    Vec3::new(0.5, 64.0, 2.5),
                    0.0,
                );
                let crate::mobs::TestMob {
                    mob: wolf,
                    base,
                    synced,
                } = &mut wolf;
                wolf.extra.tame = true;
                wolf.extra.owner = Some([0, 0, 0, OWNER as i32]);
                wolf.ai.targets.add(1, OwnerHurtBy);
                let mut lr = TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base,
                    synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut wolf.ai.targets);
                goals.tick(wolf, &mut cx);
                outcomes.push((
                    goals.is_running("OwnerHurtBy"),
                    wolf.ai.target,
                    selection.selected().map(|p| p.entity_id),
                ));
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![
                (true, Some(Who::Player), Some(VICTIM)),
                (true, Some(Who::Player), Some(VICTIM)),
                (false, None, Some(OWNER)),
                (false, None, Some(OWNER)),
                (false, None, Some(OWNER)),
            ],
            "pvp on: the attacker, seen from the owner or a bystander; pvp off or allies: none"
        );
    }
    /// `Cat.CatAvoidEntityGoal.canContinueToUse` is `!cat.isTame()
    /// && super.canContinueToUse()`: taming a fleeing cat stops the flight.
    #[test]
    #[ignore = "daily"]
    fn a_cat_stops_fleeing_when_it_is_tamed() {
        use crate::mobs::goals::Cx;
        use crate::mobs::path::{Path, PathNode, PathType};
        use crate::mobs::world::with_test_world;
        use std::sync::Arc;
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for tame in [false, true] {
                let mut kind = (*kind()).clone();
                kind.species = Species::Cat;
                let mut t =
                    crate::mobs::TestMob::new(1, Arc::new(kind), Vec3::new(0.5, 65.0, 0.5), 0.0);
                let crate::mobs::TestMob {
                    mob: m,
                    base,
                    synced,
                } = &mut t;
                m.extra.tame = tame;
                m.ai.nav.path = Some(Path {
                    nodes: vec![
                        PathNode {
                            x: 0,
                            y: 65,
                            z: 0,
                            kind: PathType::Walkable,
                        },
                        PathNode {
                            x: 2,
                            y: 65,
                            z: 0,
                            kind: PathType::Walkable,
                        },
                    ],
                    next: 0,
                    target: [2, 65, 0],
                    dist_to_target: 0.0,
                    reached: true,
                });
                let mut goal = CatAvoid(super::super::goals::AvoidEntity::new(
                    super::super::goals::Avoid::Player,
                    16.0,
                    0.8,
                    1.33,
                ));
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base,
                    synced,
                    w,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                outcomes.push(goal.can_continue(m, &mut cx));
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "an untamed cat flees; a tamed one stops"
        );
    }
}

/// `NeutralMob.isAngryAtAllPlayers`: with the `universal_anger` game rule on, a
/// wolf still angry with no target left goes for any player; with the rule off
/// it holds none, and a creative player is never one (`isValidPlayerTarget`).
#[cfg(test)]
mod universal_anger_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn universal_anger_targets_a_player_the_wolf_was_never_angered_by() {
        // (the `universal_anger` rule, the player is creative, whether the wolf
        // ends up with the player as its target).
        let cases = [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ];
        assert!(
            with_test_world(&[], |w, types| {
                for (universal_anger, creative, targets) in cases {
                    let mut w = w.clone();
                    let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
                    p.creative = creative;
                    w.player = Some(p);
                    w.universal_anger = universal_anger;
                    let kind = Arc::new(types.types["minecraft:wolf"].clone());
                    let mut t = crate::mobs::TestMob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                    let crate::mobs::TestMob {
                        mob: m,
                        base,
                        synced,
                    } = &mut t;
                    // `anger_end_time` still running, `angry_at` gone: angry, with
                    // nobody left that it was angered by.
                    m.extra.anger = 600;
                    m.extra.angry_at = None;
                    let mut goals = std::mem::take(&mut m.ai.targets);
                    let mut events = Vec::new();
                    let mut test_level = crate::health::TestLevel::new(0);
                    let level = &mut test_level.level();
                    let mut cx = Cx {
                        base,
                        synced,
                        w: &w,
                        level,
                        events: &mut events,
                    };
                    for _ in 0..200 {
                        goals.tick(m, &mut cx);
                    }
                    m.ai.targets = goals;
                    assert_eq!(
                        m.ai.target == Some(Who::Player),
                        targets,
                        "universal_anger {universal_anger}, creative {creative}"
                    );
                }
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod cat_tempt_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    /// `CatTemptGoal` overrides `canUse` with `!cat.isTame()`, and inherits
    /// `TemptGoal.canContinueToUse`, which calls `canUse()` again: taming the
    /// cat mid-tempt ends the goal. Sunrise's `CatTempt::can_continue` ran the
    /// base tempt continue, which never asked whether the cat was tamed.
    #[test]
    #[ignore = "daily"]
    fn a_tamed_cat_stops_being_tempted() {
        let mut outcomes = None;
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:cat"].clone());
            let food = kind.food.clone();
            let mut t = crate::mobs::TestMob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let crate::mobs::TestMob {
                mob: m,
                base,
                synced,
            } = &mut t;
            let mut world = w.clone();
            let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
            p.main_hand = Some("minecraft:cod".into());
            world.player = Some(p);
            m.ai.goals.add(
                4,
                CatTempt(super::super::goals::Tempt::new(0.6, food, true), None),
            );
            let mut fixture = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                base,
                synced,
                w: &world,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(m, &mut cx);
            let started = goals.is_running("CatTempt");
            m.extra.tame = true;
            goals.tick(m, &mut cx);
            outcomes = Some((started, goals.is_running("CatTempt")));
            m.ai.goals = goals;
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            Some((true, false)),
            "a wild cat is tempted; once tamed the same goal must stop"
        );
    }
}

#[cfg(test)]
mod tamable_panic_tests {
    use super::*;
    use crate::mobs::world::with_built_test_world;
    use crate::mobs::{Damage, DamageKind};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    /// Whether the mob's `TamePanic` starts after `damage`, or `None` when
    /// the extracted data is missing.
    fn panics(name: &str, setup: fn(&mut Mob), damage: DamageKind) -> Option<bool> {
        let mut outcome = None;
        let ran = with_built_test_world(
            &[],
            |world, registry| {
                for x in -2..=1 {
                    for z in -2..=1 {
                        world
                            .chunks
                            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                    }
                }
                let stone = registry.default_state("minecraft:stone").unwrap();
                for x in -8..=8 {
                    for z in -8..=8 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                let kind = Arc::new(types.types[name].clone());
                let mut t = crate::mobs::TestMob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let crate::mobs::TestMob {
                    mob: m,
                    base,
                    synced,
                } = &mut t;
                setup(m);
                m.random.set_seed(99);
                base.flags.insert(BaseFlags::ON_GROUND);
                m.last_damage = Some((Damage::of(damage), i64::from(base.tick_count)));
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(0);
                let mut cx = Cx {
                    base,
                    synced,
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(m, &mut cx);
                outcome = Some(goals.is_running("TamePanic"));
                m.ai.goals = goals;
            },
        );
        ran.then_some(outcome).flatten()
    }

    /// `TamableAnimal.TamableAnimalPanicGoal` is built with a damage tag: a
    /// cat's and a parrot's take the default `#panic_causes` (any damage that
    /// makes a mob panic), a wolf's `#panic_environmental_causes` (fire,
    /// freezing, cactus, lightning, lava...).
    #[test]
    #[ignore = "daily"]
    fn tamable_animals_panic_from_the_damage_they_fear() {
        // Needs the extracted mob data (`with_built_test_world`); CI has none.
        let (Some(cat), Some(frozen), Some(hit)) = (
            panics("minecraft:cat", register_cat, DamageKind::PlayerAttack),
            panics("minecraft:wolf", register, DamageKind::Freeze),
            panics("minecraft:wolf", register, DamageKind::PlayerAttack),
        ) else {
            eprintln!("skipped: no extracted mob data");
            return;
        };
        assert!(cat, "a cat hit by a player runs");
        assert!(frozen, "a freezing wolf runs");
        assert!(!hit, "a wolf hit by a player does not panic");
    }
}

#[cfg(test)]
mod non_tame_tests {
    use super::*;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    /// `NonTameRandomTargetGoal.canContinueToUse` re-tests the subclass
    /// selector: a baby turtle (`Turtle.BABY_ON_LAND_SELECTOR`) that enters
    /// water is no longer a valid target.
    #[test]
    #[ignore = "daily"]
    fn a_non_tame_target_stops_when_the_baby_turtle_enters_water() {
        let mut kinds = None;
        if !with_test_world(&[], |_, types| {
            kinds = Some((
                Arc::new(types.types["minecraft:cat"].clone()),
                Arc::new(types.types["minecraft:turtle"].clone()),
            ));
        }) {
            return;
        }
        let Some((cat, turtle)) = kinds else { return };
        let mut turtle = crate::mobs::TestMob::new(2, turtle, Vec3::new(2.5, 64.0, 0.5), 0.0);
        turtle.extra.age = -24000;
        let mut m = crate::mobs::TestMob::new(1, cat, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.ai.goals.add(
            1,
            NonTameTarget::new(
                NearestTarget::new(Prey::Filter(baby_turtle_on_land), false).interval(0),
            ),
        );
        let tick = |t: &mut crate::mobs::TestMob, w: &MobWorld| {
            let crate::mobs::TestMob {
                mob: m,
                base,
                synced,
            } = t;
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                base,
                synced,
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(m, &mut cx);
            let running = goals.is_running("NonTameRandomTargetGoal");
            m.ai.goals = goals;
            running
        };
        let land = [turtle.seen(
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )];
        let mut started = None;
        if !with_test_world(&land, |w, _| started = Some(tick(&mut m, w))) {
            return;
        }
        turtle.base.flags.insert(BaseFlags::IN_WATER);
        let water = [turtle.seen(
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )];
        let mut stopped = None;
        if !with_test_world(&water, |w, _| stopped = Some(!tick(&mut m, w))) {
            return;
        }
        assert_eq!(
            (started, stopped),
            (Some(true), Some(true)),
            "a baby turtle on land is hunted and one in water is not"
        );
    }
}

#[cfg(test)]
#[path = "pet_pose_tests.rs"]
mod pet_pose_tests;
