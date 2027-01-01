//! Armadillos (`Armadillo`, `ArmadilloAi`): a player who sprints or rides
//! nearby, an undead mob or the last attacker scares one into a ball (IDLE,
//! ROLLING, SCARED, UNROLLING); it peeks out now and then, and a ball takes
//! less damage. The brain's `ARMADILLO_SCARE_DETECTED` sensor, its
//! `DANGER_DETECTED_RECENTLY` memory and the `ArmadilloBallUp` behaviour are
//! kept in `State`; the walking behaviours are the goals of `register`.
//! AnimState states: roll out, roll up, peek.
use super::{
    Damage, Mob, MobEvent, MobRides, MobSyncedRef, MobWorld, Who,
    goals::{
        Breed, Cx, Float, Goal, LOOK, LookAtPlayer, MOVE, Panic, RandomLookAround, Stroll, Tempt,
        goal_clone,
    },
};
#[cfg(test)]
use super::{DamageKind, Species};
use crate::store::base::{BaseFlags, EntityBase};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_game_data::tags::{DamageTypeTag, EntityTypeTag, TagGeneration};

pub const IDLE: u8 = 0;
pub const ROLLING: u8 = 1;
pub const SCARED: u8 = 2;
pub const UNROLLING: u8 = 3;

const ROLL_OUT: usize = 0;
const ROLL_UP: usize = 1;
const PEEK: usize = 2;

/// `ArmadilloState.animationDuration`.
fn animation_duration(state: u8) -> i32 {
    match state {
        ROLLING => 10,
        SCARED => 50,
        UNROLLING => 30,
        _ => 0,
    }
}

/// `Armadillo.ARMADILLO_STATE` and the brain's memory and behaviour.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub state: u8,
    /// `inStateTicks`.
    pub in_state_ticks: i32,
    /// `DANGER_DETECTED_RECENTLY`: ticks to live, 0 when absent.
    danger: i32,
    /// Ticks to the sensor's next scan.
    sensor: i32,
    /// `ArmadilloBallUp`: running, its peek timer and whether it saw the
    /// danger around last tick.
    ball_up: bool,
    next_peek: i32,
    danger_was_around: bool,
    /// Whether the PANIC activity was the active one after the last tick.
    panic_activity: bool,
    /// `peekReceivedClient`.
    peek_received: bool,
}

pub fn register(m: &mut Mob) {
    let mut panic = Panic::new(2.0);
    panic.environmental = true;
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, ArmadilloPanic(panic));
    g.add(2, Rolled);
    // ArmadilloAi.initIdleActivity: AnimalMakeLove(1.0), then RunOne of
    // FollowTemptation(1.25, armadillo_food) and BabyFollowAdult(5..16, 1.25).
    g.add(3, Idle(Breed::new(1.0)));
    let tempt = Tempt::new(1.25, m.kind.food.clone(), false);
    g.add(4, Idle(ArmadilloTempt(tempt)));
    g.add(4, Idle(BabyFollowAdult::default()));
    g.add(5, Stroll::avoiding_water(1.0));
    g.add(6, LookAtPlayer::new(6.0));
    g.add(7, RandomLookAround::default());
    // LivingEntity(): `makeBrain` after the yaw; then Armadillo(), after
    // `setCanFloat`, `scuteTime = pickNextScuteDropTime()`. All from the
    // armadillo's own random.
    delay_sensors(m);
    m.extra.egg_time = super::ai::next_scute_time(m);
}

/// `Armadillo.readAdditionalSaveData`, after `LivingEntity`'s, which makes the
/// brain again (its sensors delayed) when the tag has a `Brain`: the saved
/// state through `switchToState` (`onSyncedDataUpdated` then restarts the time
/// in that state), idle for a save that names none; then the time to the next
/// scute when saved. Absent, it stays the constructor's draw: no second draw
/// from the armadillo's random.
pub fn load(m: &mut Mob, brain: bool, state: Option<&str>, scute_time: Option<i32>) {
    if brain {
        delay_sensors(m);
    }
    set_state(m, state_by_name(state));
    if let Some(t) = scute_time {
        m.extra.egg_time = t;
    }
}

/// `Brain.Provider.makeBrain`: `Sensor.randomlyDelayStart` for each sensor of
/// `BRAIN_PROVIDER`, in its order, from the armadillo's own random: nearest
/// living entities, hurt by, food temptations and nearest adult (`nextInt(20)`
/// each), then the scare sensor (`nextInt(5)`), whose draw is the time to its
/// first scan. The constructor runs it, and a load whose tag has a `Brain`
/// (`LivingEntity.readAdditionalSaveData` makes the brain again).
pub fn delay_sensors(m: &mut Mob) {
    for _ in 0..4 {
        let _ = m.random.next_int_bound(20);
    }
    m.extra.armadillo.sensor = m.random.next_int_bound(5).unwrap_or(0);
}

/// `AdultSensor` and `BabyFollowAdult.create(5..16, 1.25)`: a baby with no walk
/// target walks towards the nearest adult of its kind in sight that is 5 to 17
/// blocks away, until it is within 4.
#[derive(Clone, Debug, Default)]
struct BabyFollowAdult {
    adult: Option<u32>,
}
/// `UniformInt.of(5, 16)`'s bounds and `speedModifier`.
const FOLLOW_MIN: f64 = 5.0;
const FOLLOW_MAX: f64 = 16.0;
const FOLLOW_SPEED: f64 = 1.25;
/// The armadillo's `FOLLOW_RANGE` attribute, the sensor's reach.
const FOLLOW_RANGE: f64 = 16.0;
impl BabyFollowAdult {
    /// `NearestVisibleLivingEntities.findClosest(same type and not a baby)`, of the living
    /// entities `NearestLivingEntitySensor.doTick` finds: those whose boxes meet the baby's box
    /// inflated by its `FOLLOW_RANGE` (16, `Mob.createMobAttributes`).
    fn nearest_adult(m: &mut Mob, cx: &mut Cx) -> Option<u32> {
        let species = m.species();
        let area = m
            .bounds(cx.base)
            .inflate(Vec3::new(FOLLOW_RANGE, FOLLOW_RANGE, FOLLOW_RANGE));
        let ids: Vec<(u32, f64)> =
            cx.w.others_near(area)
                .filter(|s| s.alive && !s.baby && s.species == species && s.bounds.intersects(area))
                .map(|s| (s.id, m.distance_sqr(cx.base, s.position)))
                .collect();
        let mut best: Option<(u32, f64)> = None;
        for (id, d) in ids {
            if best.is_none_or(|b| d < b.1) && m.sees(cx.base, cx.w, Who::Mob(id)) {
                best = Some((id, d));
            }
        }
        best.map(|b| b.0)
    }
    fn target(&self, m: &Mob, cx: &Cx) -> Option<([f64; 3], f64)> {
        let s = cx.w.seen(self.adult?)?;
        Some((
            [s.position.x, s.position.y, s.position.z],
            m.distance_sqr(cx.base, s.position),
        ))
    }
}
impl Goal for BabyFollowAdult {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if !m.is_baby() || !m.ai.nav.is_done() {
            return false;
        }
        self.adult = Self::nearest_adult(m, cx);
        self.target(m, cx).is_some_and(|(_, d)| {
            (FOLLOW_MIN * FOLLOW_MIN..(FOLLOW_MAX + 1.0) * (FOLLOW_MAX + 1.0)).contains(&d)
        })
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.is_baby()
            && !m.ai.nav.is_done()
            && self
                .target(m, cx)
                .is_some_and(|(_, d)| d > (FOLLOW_MIN - 1.0) * (FOLLOW_MIN - 1.0))
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some((at, _)) = self.target(m, cx) {
            m.nav_move_to_entity(
                cx.base,
                cx.synced.read(),
                cx.w,
                at,
                FOLLOW_MIN as i32 - 1,
                FOLLOW_SPEED,
            );
        }
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _cx: &mut Cx) {
        m.nav_stop();
        self.adult = None;
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(s) = self.adult.and_then(|a| cx.w.seen(a)) {
            m.look_at([s.position.x, s.eye_y, s.position.z]);
        }
    }
}

/// `Armadillo.isScared`.
pub fn scared(m: &Mob) -> bool {
    m.extra.armadillo.state != IDLE
}
/// `Armadillo.mobInteract` on a client: a rolled-up armadillo returns FAIL
/// before `Animal.mobInteract`, so its food does not consume the click. A
/// brush still goes on to `brushOffScute`.
pub fn client_rejects_food(m: &Mob, item: &str) -> bool {
    scared(m) && item != "minecraft:brush"
}
/// `ArmadilloState.shouldHideInShell`: the model shows its shell.
pub fn hiding_in_shell(m: &Mob) -> bool {
    let a = &m.extra.armadillo;
    match a.state {
        ROLLING => a.in_state_ticks > 5,
        SCARED => true,
        UNROLLING => a.in_state_ticks < 26,
        _ => false,
    }
}
/// `Armadillo.getState`, as it is synched.
pub fn state(m: &Mob) -> u8 {
    m.extra.armadillo.state
}
/// `Armadillo.switchToState` and `onSyncedDataUpdated(ARMADILLO_STATE)`.
pub fn set_state(m: &mut Mob, state: u8) {
    m.extra.armadillo.state = state;
}
/// `ArmadilloState`'s name (`StringRepresentable`, which its `CODEC` writes):
/// what `Armadillo.addAdditionalSaveData` stores under `state`.
pub fn state_name(state: u8) -> &'static str {
    match state {
        ROLLING => "rolling",
        SCARED => "scared",
        UNROLLING => "unrolling",
        _ => "idle",
    }
}
/// `ArmadilloState.CODEC` read back: a name that is no state, and no name at
/// all, are `IDLE` (`read("state", CODEC).orElse(IDLE)`).
pub fn state_by_name(name: Option<&str>) -> u8 {
    match name {
        Some("rolling") => ROLLING,
        Some("scared") => SCARED,
        Some("unrolling") => UNROLLING,
        _ => IDLE,
    }
}
/// `Armadillo.canStayRolledUp`.
fn can_stay_rolled_up(m: &Mob, base: &EntityBase, rides: &dyn MobRides) -> bool {
    let id = base.id.get();
    !m.ai.panicking
        && !base.flags.contains(BaseFlags::IN_WATER)
        && !base.flags.contains(BaseFlags::IN_LAVA)
        && m.extra.leash.is_none()
        && rides.vehicle(id).is_none()
        && rides.first_passenger(id).is_none()
}
/// `Entity.playSound(sound)`.
fn play(
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
    sound: &'static str,
) {
    if !synced.silent() {
        let p = base.position();
        let at = [p.x, p.y, p.z];
        events.push(MobEvent::Sound(sound, at, 1.0, 1.0));
    }
}
/// `Entity.gameEvent(GameEvent.ENTITY_ACTION)` at the armadillo, silent or not.
fn entity_action(base: &EntityBase, events: &mut Vec<MobEvent>) {
    let p = base.position();
    events.push(MobEvent::GameEvent {
        event: "minecraft:entity_action",
        at: [p.x, p.y, p.z],
        source: base.id.get(),
        state: sunrise_world::registry::BlockStateId(0),
    });
}
/// `Armadillo.rollUp`.
fn roll_up(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    if !scared(m) {
        super::creaking::stop_in_place(m, base);
        m.extra.in_love = 0;
        entity_action(base, events);
        if !synced.silent() {
            m.voice(base, synced, "entity.armadillo.roll", events);
        }
        set_state(m, ROLLING);
    }
}
/// `Armadillo.rollOut`.
fn roll_out(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, events: &mut Vec<MobEvent>) {
    if scared(m) {
        entity_action(base, events);
        if !synced.silent() {
            m.voice(base, synced, "entity.armadillo.unroll_finish", events);
        }
        set_state(m, IDLE);
    }
}

/// `Armadillo.hurtServer`: a ball takes half of the damage past the first
/// point (below it a negative amount, which `LivingEntity.hurtServer` makes 0).
pub fn reduce_damage(m: &Mob, amount: f32) -> f32 {
    if scared(m) {
        (amount - 1.0) / 2.0
    } else {
        amount
    }
}
/// `Armadillo.actuallyHurt`: a hit by a living thing curls it up (and keeps
/// the danger in mind for 80 ticks), a hit by fire and the like unrolls it.
pub fn after_hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn MobRides,
    source: &Damage,
    tags: &TagGeneration,
) {
    if synced.no_ai() || synced.health() <= 0.0 {
        return;
    }
    let mut events = Vec::new();
    if source.attacker.is_some() {
        m.extra.armadillo.danger = 80;
        if can_stay_rolled_up(m, base, rides) {
            roll_up(m, base, synced, &mut events);
        }
    } else if environmental(source, tags) {
        roll_out(m, base, synced, &mut events);
    }
    m.outbox.append(&mut events);
}
/// `DamageTypeTags.PANIC_ENVIRONMENTAL_CAUSES`.
pub fn environmental(source: &Damage, tags: &TagGeneration) -> bool {
    source.has(DamageTypeTag::PanicEnvironmentalCauses, tags)
}
/// The hurt sound: a ball's is muffled, and it has no ambient sound
/// (`getAmbientSound`, `getHurtSound`); empty is none.
pub fn sounds(m: &Mob) -> [&'static str; 3] {
    let [ambient, hurt, death] = m.kind.sounds;
    if scared(m) {
        ["", "entity.armadillo.hurt_reduced", death]
    } else {
        [ambient, hurt, death]
    }
}

/// `Armadillo.isScaredBy` for the nearby living entities: within 7 blocks
/// sideways and 2 up and down, an undead mob, the last attacker, or a
/// player who sprints or rides.
fn scared_by_someone(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    let area = m.bounds(base).inflate(Vec3::new(7.0, 2.0, 7.0));
    let attacker =
        m.ai.last_hurt_by
            .filter(|_| base.tick_count as i32 - m.ai.last_hurt_by_time <= 100);
    if let Some(p) = w.selected_player()
        && p.alive
        && !p.spectator
        && p.bounds.intersects(area)
        && (attacker == Some(Who::Player) || p.sprinting || p.riding)
    {
        return true;
    }
    w.others_near(area).any(|s| {
        s.id != base.id.get()
            && s.alive
            && s.bounds.intersects(area)
            && (w.entity_type_has(EntityTypeTag::Undead, s.kind.type_key)
                || attacker == Some(Who::Mob(s.id)))
    })
}

/// `Armadillo.customServerAiStep`'s brain: memories expire, the scare
/// sensor scans every fifth tick, the core's rolling out, then the
/// `ArmadilloBallUp` behaviour of the PANIC activity.
pub fn server_ai_step(m: &mut Mob, cx: &mut Cx) {
    let events = &mut *cx.events;
    let a = &mut m.extra.armadillo;
    if a.danger > 0 {
        a.danger -= 1;
    }
    a.sensor -= 1;
    if a.sensor <= 0 {
        a.sensor = 5;
        if !can_stay_rolled_up(m, cx.base, cx.w.rides) {
            m.extra.armadillo.danger = 0;
        } else if scared_by_someone(m, cx.base, cx.w) {
            m.extra.armadillo.danger = 80;
        }
    }
    // ARMADILLO_ROLLING_OUT: no danger left in mind.
    if m.extra.armadillo.danger == 0 && scared(m) {
        roll_out(m, cx.base, cx.synced.read(), events);
    }
    if m.extra.armadillo.panic_activity
        && !m.extra.armadillo.ball_up
        && cx.base.flags.contains(BaseFlags::ON_GROUND)
        && !liquid(cx.base)
    {
        // ArmadilloBallUp.start.
        m.extra.armadillo.ball_up = true;
        roll_up(m, cx.base, cx.synced.read(), events);
    }
    if m.extra.armadillo.ball_up {
        ball_up_tick(m, cx.base, cx.synced.read(), cx.w.rides, events);
    }
    let a = &mut m.extra.armadillo;
    a.panic_activity = a.danger > 0 && !m.ai.panicking;
}
fn liquid(base: &EntityBase) -> bool {
    base.flags.contains(BaseFlags::IN_WATER) || base.flags.contains(BaseFlags::IN_LAVA)
}
/// `ArmadilloBallUp.tickOrStop`.
fn ball_up_tick(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn MobRides,
    events: &mut Vec<MobEvent>,
) {
    if !scared(m) {
        // canStillUse is false: stop.
        m.extra.armadillo.ball_up = false;
        if !can_stay_rolled_up(m, base, rides) {
            roll_out(m, base, synced, events);
        }
        return;
    }
    let a = &mut m.extra.armadillo;
    if a.next_peek > 0 {
        a.next_peek -= 1;
    }
    if a.state == ROLLING && a.in_state_ticks > animation_duration(ROLLING) {
        set_state(m, SCARED);
        if base.flags.contains(BaseFlags::ON_GROUND) {
            play(base, synced, events, "entity.armadillo.land");
        }
        return;
    }
    let danger = m.extra.armadillo.danger;
    let around = danger > 75;
    if around != m.extra.armadillo.danger_was_around {
        m.extra.armadillo.next_peek = next_peek_timer(m);
    }
    m.extra.armadillo.danger_was_around = around;
    let state = m.extra.armadillo.state;
    if state == SCARED {
        if m.extra.armadillo.next_peek == 0 && base.flags.contains(BaseFlags::ON_GROUND) && around {
            peek(m, base, events);
            m.extra.armadillo.next_peek = next_peek_timer(m);
        }
        if danger < animation_duration(UNROLLING) {
            play(base, synced, events, "entity.armadillo.unroll_start");
            set_state(m, UNROLLING);
        }
    } else if state == UNROLLING && danger > animation_duration(UNROLLING) {
        set_state(m, SCARED);
    }
}
/// `ArmadilloBallUp.pickNextPeekTimer`.
fn next_peek_timer(m: &mut Mob) -> i32 {
    animation_duration(SCARED) + m.random.next_int_between_inclusive(100, 400).unwrap_or(100)
}
/// `level.broadcastEntityEvent(body, 64)`; the sound is the client's
/// `playLocalSound`, which the server plays for everyone here.
fn peek(m: &mut Mob, base: &EntityBase, events: &mut Vec<MobEvent>) {
    entity_event(m, 64);
    let p = base.position();
    let at = [p.x, p.y, p.z];
    events.push(MobEvent::EntityEvent {
        mob: base.id.get(),
        event: 64,
        at,
    });
}
/// `Armadillo.handleEntityEvent`: 64 is a peek.
pub fn entity_event(m: &mut Mob, event: u8) {
    if event == 64 {
        m.extra.armadillo.peek_received = true;
    }
}

/// `Armadillo.tick`: the animation states on a client, the ball's head held
/// to its body, and `inStateTicks`. Server and client both run it.
pub fn tick(m: &mut Mob, base: &EntityBase) {
    animate(m, base);
    if scared(m) {
        // clampHeadRotationToBody with getMaxHeadYRot 0.
        m.head_yaw += super::living::wrap(m.body_yaw - m.head_yaw);
    }
    m.extra.armadillo.in_state_ticks += 1;
}
/// `Armadillo.setupAnimationStates`.
fn animate(m: &mut Mob, base: &EntityBase) {
    let age = base.tick_count as f32;
    let a = &mut m.extra.armadillo;
    let s = &mut m.anim.states;
    match a.state {
        ROLLING => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].start_if_stopped(age);
            s[PEEK].stop();
        }
        SCARED => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].stop();
            if a.peek_received {
                s[PEEK].stop();
                a.peek_received = false;
            }
            if a.in_state_ticks == 0 {
                s[PEEK].start(age);
                s[PEEK].fast_forward(animation_duration(SCARED));
            } else {
                s[PEEK].start_if_stopped(age);
            }
        }
        UNROLLING => {
            s[ROLL_OUT].start_if_stopped(age);
            s[ROLL_UP].stop();
            s[PEEK].stop();
        }
        _ => {
            s[ROLL_OUT].stop();
            s[ROLL_UP].stop();
            s[PEEK].stop();
        }
    }
}

/// `ArmadilloAi.ArmadilloPanic`: it unrolls, then runs.
#[derive(Clone, Debug)]
struct ArmadilloPanic(Panic);
impl Goal for ArmadilloPanic {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn name(&self) -> &'static str {
        "Panic"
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
        roll_out(m, cx.base, cx.synced.read(), cx.events);
        self.0.start(m, cx);
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
}
/// A behaviour of the IDLE activity: `ArmadilloAi.updateActivity` picks
/// PANIC over it while danger is in mind and it is not panicking, and a
/// ball does not walk (`ArmadilloAi$1`, its `MoveToTargetSink`).
#[derive(Clone, Debug)]
struct Idle<G>(G);
fn idle(m: &Mob) -> bool {
    !scared(m) && !m.extra.armadillo.panic_activity
}
impl<G: Goal + Clone + 'static> Goal for Idle<G> {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn name(&self) -> &'static str {
        self.0.name()
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        idle(m) && self.0.can_use(m, cx)
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        idle(m) && self.0.can_continue(m, cx)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.start(m, cx);
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    #[inline]
    fn every_tick(&self) -> bool {
        self.0.every_tick()
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.tick(m, cx);
    }
}
/// `FollowTemptation` with `ArmadilloAi.initIdleActivity`'s close enough
/// distance: 1 block for a baby, 2 for an adult.
#[derive(Clone, Debug)]
struct ArmadilloTempt(Tempt);
impl Goal for ArmadilloTempt {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        self.0.flags()
    }
    #[inline]
    fn name(&self) -> &'static str {
        self.0.name()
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
        self.0.start(m, cx);
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop(m, cx);
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.0.stop_distance = if m.is_baby() { 1.0 } else { 2.0 };
        self.0.tick(m, cx);
    }
}
/// The behaviours that do not run while the armadillo is a ball: its
/// `MoveToTargetSink` and the idle activity's walking and looking.
#[derive(Clone, Debug)]
struct Rolled;
impl Goal for Rolled {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, _cx: &mut Cx) -> bool {
        scared(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::TestMob;
    use crate::mobs::sensor_scan_tests::kind;
    use std::sync::Arc;

    /// An armadillo on the ground.
    fn armadillo() -> TestMob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:armadillo".into();
        k.species = Species::Armadillo;
        let mut m = TestMob::new(1, kind, Vec3::ZERO, 0.0);
        m.base.flags.insert(BaseFlags::ON_GROUND);
        m
    }

    /// Spider eyes are armadillo food. Rolled up, the click fails; a brush
    /// does not. Idle, food is left to `Animal.mobInteract`.
    #[test]
    fn a_rolled_up_armadillo_refuses_food() {
        let mut m = armadillo();
        set_state(&mut m, SCARED);
        assert!(client_rejects_food(&m, "minecraft:spider_eye"));
        assert!(!client_rejects_food(&m, "minecraft:brush"));
        set_state(&mut m, IDLE);
        assert!(!client_rejects_food(&m, "minecraft:spider_eye"));
    }

    #[test]
    fn a_hit_rolls_it_up_into_a_ball() {
        // Armadillo.actuallyHurt: a hit by a living thing curls it up and
        // keeps the danger in mind for 80 ticks, so the model shows the
        // shell instead of the armadillo (#2759).
        let mut m = armadillo();
        let tags = sunrise_entity_data::damage::test_generation(&[]);
        after_hurt(
            &mut m.mob,
            &mut m.base,
            m.synced.read(),
            &crate::mobs::EmptyRides,
            &Damage::player([0.0, 0.0, 0.0]),
            &tags,
        );
        assert_eq!(state(&m), ROLLING);
        // Armadillo.rollUp: the roll sound.
        assert!(
            m.outbox
                .iter()
                .any(|e| matches!(e, MobEvent::Sound(s, ..) if *s == "entity.armadillo.roll")),
            "the roll plays its sound"
        );
        // ArmadilloState.shouldHideInShell: the shell shows after five ticks.
        for _ in 0..6 {
            tick(&mut m.mob, &m.base);
        }
        assert!(hiding_in_shell(&m), "the model shows the shell");
    }

    /// Armadillo.rollUp and rollOut post `GameEvent.ENTITY_ACTION` (#8714),
    /// silent or not, for the sculk sensors and wardens nearby.
    #[test]
    fn rolling_up_and_out_posts_entity_action() {
        let action = |events: &[MobEvent]| {
            events.iter().any(|e| {
                matches!(e, MobEvent::GameEvent { event, source: 1, .. }
                    if *event == "minecraft:entity_action")
            })
        };
        let mut m = armadillo();
        m.synced.set_silent(true);
        let mut events = Vec::new();
        roll_up(&mut m.mob, &mut m.base, m.synced.read(), &mut events);
        assert_eq!(state(&m), ROLLING);
        assert!(action(&events), "rolling up posts entity_action");
        let mut events = Vec::new();
        roll_out(&mut m.mob, &m.base, m.synced.read(), &mut events);
        assert_eq!(state(&m), IDLE);
        assert!(action(&events), "rolling out posts entity_action");
        // Neither posts anything when it doesn't change state.
        let mut events = Vec::new();
        roll_out(&mut m.mob, &m.base, m.synced.read(), &mut events);
        assert!(!action(&events));
    }

    /// Runs the goals of `m` for `ticks` ticks; the events.
    fn run_goals(t: &mut TestMob, w: &MobWorld, ticks: u32) -> Vec<MobEvent> {
        let mut events = Vec::new();
        let mut goals = std::mem::take(&mut t.mob.ai.goals);
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut cx = Cx {
            base: &mut t.base,
            synced: &mut t.synced,
            w,
            level,
            events: &mut events,
        };
        for _ in 0..ticks {
            goals.tick(&mut t.mob, &mut cx);
        }
        t.mob.ai.goals = goals;
        events
    }
    /// Real armadillos from the vanilla data, with their goals, at these
    /// spots; `None` without the data.
    fn real<const N: usize>(at: [[f64; 3]; N]) -> Option<[TestMob; N]> {
        let mut out = None;
        crate::mobs::world::with_test_world(&[], |_, types| {
            let kind = Arc::new(types.types["minecraft:armadillo"].clone());
            let mut id = 0;
            out = Some(at.map(|[x, y, z]| {
                id += 1;
                let mut m = TestMob::new(id, kind.clone(), Vec3::new(x, y, z), 0.0);
                m.base.flags.insert(BaseFlags::ON_GROUND);
                m
            }));
        });
        out
    }

    #[test]
    #[ignore = "daily"]
    fn two_armadillos_in_love_make_a_baby() {
        // ArmadilloAi.initIdleActivity: AnimalMakeLove(ARMADILLO, 1.0), so two
        // armadillos fed spider eyes breed (#3512).
        let Some([mut a, mut b, mut c]) =
            real([[0.5, 64.0, 0.5], [2.5, 64.0, 0.5], [0.5, 64.0, 1.5]])
        else {
            return;
        };
        for m in [&mut a, &mut b, &mut c] {
            m.extra.in_love = 600;
        }
        let partner = [b.seen(
            &crate::mobs::EmptyRides,
            None,
            &crate::items::Items::empty(),
        )];
        crate::mobs::world::with_test_world(&partner, |w, _| {
            let events = run_goals(&mut a, w, 80);
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::Breed {
                        parent: 1,
                        partner: 2,
                        ..
                    }
                )),
                "the pair breeds"
            );
            assert_eq!(a.extra.in_love, 0);
            assert_eq!(a.extra.age, 6000, "the parent rests");

            // ArmadilloAi.updateActivity: with danger in mind and no panic,
            // PANIC replaces IDLE and its behaviours do not run, nor do a
            // ball's.
            c.extra.armadillo.panic_activity = true;
            let events = run_goals(&mut c, w, 80);
            assert!(!events.iter().any(|e| matches!(e, MobEvent::Breed { .. })));
            assert!(!c.ai.goals.is_running("Breed"));
            c.extra.armadillo.panic_activity = false;
            set_state(&mut c, SCARED);
            run_goals(&mut c, w, 1);
            assert!(!c.ai.goals.is_running("Breed"), "a ball does not breed");
            set_state(&mut c, IDLE);
            run_goals(&mut c, w, 1);
            assert!(c.ai.goals.is_running("Breed"), "it looks for its mate");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_armadillo_follows_an_adult() {
        // BabyFollowAdult(5..16, 1.25) in the idle activity.
        let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [8.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(
            &[adult.seen(
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )],
            |w, _| {
                run_goals(&mut baby, w, 1);
                assert!(baby.ai.goals.is_running("BabyFollowAdult"));
                set_state(&mut baby, SCARED);
                run_goals(&mut baby, w, 1);
                assert!(
                    !baby.ai.goals.is_running("BabyFollowAdult"),
                    "not as a ball"
                );
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_follows_only_adults_its_sensor_box_meets() {
        // NearestLivingEntitySensor.doTick: the entities whose boxes meet the baby's box inflated
        // by FOLLOW_RANGE (16). Both adults are within BabyFollowAdult's 17 blocks. The baby's box
        // (0.35 to 0.7 wide, by its age scale) inflated reaches x = 16.675 to 16.85: the adult at
        // x = 17.0 (0.7 wide, its box from 16.65) is found, the one at x = 17.2 (from 16.85) is
        // not, though a scan of every mob returns it.
        for (x, follows) in [(17.0, true), (17.2, false)] {
            let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [x, 64.0, 0.5]]) else {
                return;
            };
            baby.extra.age = -24000;
            crate::mobs::world::with_test_world(
                &[adult.seen(
                    &crate::mobs::EmptyRides,
                    None,
                    &crate::items::Items::empty(),
                )],
                |w, _| {
                    run_goals(&mut baby, w, 1);
                    assert_eq!(
                        baby.ai.goals.is_running("BabyFollowAdult"),
                        follows,
                        "x = {x}"
                    );
                },
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_baby_stays_when_the_adult_is_within_five_blocks() {
        // BabyFollowAdult: `!closerThan(adult, 5)`.
        let Some([mut baby, adult]) = real([[0.5, 64.0, 0.5], [4.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(
            &[adult.seen(
                &crate::mobs::EmptyRides,
                None,
                &crate::items::Items::empty(),
            )],
            |w, _| {
                run_goals(&mut baby, w, 1);
                assert!(!baby.ai.goals.is_running("BabyFollowAdult"));
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_tempted_baby_comes_closer_than_an_adult() {
        // ArmadilloAi.initIdleActivity: FollowTemptation is close enough at
        // 1 block for a baby and 2 for an adult.
        let Some([mut baby, mut adult]) = real([[0.5, 64.0, 0.5], [4.5, 64.0, 0.5]]) else {
            return;
        };
        baby.extra.age = -24000;
        crate::mobs::world::with_test_world(&[], |w, _| {
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut tempt = ArmadilloTempt(Tempt::new(1.25, baby.kind.food.clone(), false));
            let mut baby_cx = Cx {
                base: &mut baby.base,
                synced: &mut baby.synced,
                w,
                level: &mut *level,
                events: &mut events,
            };
            tempt.tick(&mut baby.mob, &mut baby_cx);
            assert_eq!(tempt.0.stop_distance, 1.0);
            let mut adult_cx = Cx {
                base: &mut adult.base,
                synced: &mut adult.synced,
                w,
                level,
                events: &mut events,
            };
            tempt.tick(&mut adult.mob, &mut adult_cx);
            assert_eq!(tempt.0.stop_distance, 2.0);
        });
    }

    #[test]
    fn campfire_damage_is_fire_and_has_no_knockback_but_does_not_cause_panic() {
        // `campfire` is in #is_fire and #no_knockback, but in neither
        // #panic_causes nor #panic_environmental_causes (#4037).
        let source = Damage::of(DamageKind::Campfire);
        let tags = sunrise_entity_data::damage::test_generation(&[]);
        assert!(source.has(DamageTypeTag::IsFire, &tags));
        assert!(source.has(DamageTypeTag::NoKnockback, &tags));
        assert!(!source.has(DamageTypeTag::PanicCauses, &tags));
        assert!(!environmental(&source, &tags));
    }
    /// `Armadillo.addAdditionalSaveData` writes `state` (the `ArmadilloState`
    /// name, always) and `readAdditionalSaveData` switches to it, `idle` when
    /// the save names none. Sunrise models the state and wrote only
    /// `scute_time`, so a rolled-up armadillo unloaded with its chunk came back
    /// idle: hits it took for half the damage past the first point cost it the
    /// whole amount, and its shell went away.
    #[test]
    fn a_rolled_up_armadillo_keeps_its_state_through_the_chunk_save() {
        use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
        use sunrise_core::nbt::Tag;
        fn armadillo_tag(state: Option<&str>) -> Tag {
            let mut fields = vec![
                ("id", Tag::String("minecraft:armadillo".into())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.5_f64.to_bits()),
                        Tag::Double(64.0_f64.to_bits()),
                        Tag::Double(0.5_f64.to_bits()),
                    ]),
                ),
            ];
            if let Some(state) = state {
                fields.push(("state", Tag::String(state.into())));
            }
            Tag::compound(fields)
        }
        let types = [("minecraft:armadillo".into(), armadillo().kind.clone())].into();
        // A ball takes half of the damage past the first point, and hides in
        // its shell once the roll is five ticks in.
        let (ball_base, mut ball, ball_synced) =
            mob_from_nbt(&armadillo_tag(Some("rolling")), &types, 1, None).unwrap();
        assert_eq!(state(&ball), ROLLING, "the loaded state");
        assert_eq!(reduce_damage(&ball, 10.0), 4.5, "a rolling armadillo");
        ball.extra.armadillo.in_state_ticks = 6;
        assert!(hiding_in_shell(&ball), "six ticks into the roll");
        // The save names the state the armadillo is in now, not the one its
        // compound came in with (`store`, not `storeNullable`).
        let saved = mob_to_nbt(
            &ball,
            &ball_base,
            ball_synced.read(),
            Some(&armadillo_tag(Some("idle"))),
            None,
            |_| None,
            &Default::default(),
        );
        assert_eq!(saved.get("state"), Some(&Tag::String("rolling".into())));
        let (_, back, _) = mob_from_nbt(&saved, &types, 2, None).unwrap();
        assert_eq!(state(&back), ROLLING, "the reloaded state");
        assert_eq!(reduce_damage(&back, 10.0), 4.5);
        // `switchToState` restarts the time in the state
        // (`onSyncedDataUpdated`), so the shell goes in again six ticks later.
        assert_eq!(back.extra.armadillo.in_state_ticks, 0);
        assert!(!hiding_in_shell(&back), "a reload restarts the roll");
        // No state, or a name that is no state: `orElse(IDLE)`, full damage.
        for absent in [None, Some("sneaking")] {
            let (_, idle, _) = mob_from_nbt(&armadillo_tag(absent), &types, 3, None).unwrap();
            assert_eq!(state(&idle), IDLE, "{absent:?}");
            assert_eq!(reduce_damage(&idle, 10.0), 10.0, "{absent:?}");
        }
    }
}

#[cfg(test)]
mod panic_environmental_tests {
    use super::*;

    /// `#panic_environmental_causes` from the vanilla data: every type in it
    /// panics the armadillo (`Armadillo.actuallyHurt` rolls out).
    #[test]
    fn the_environmental_causes_are_vanillas_tag() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION)
            .join("data/minecraft/tags/damage_type/panic_environmental_causes.json");
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut ids: Vec<&str> = json["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        ids.sort_unstable();
        let kinds = [
            ("minecraft:cactus", DamageKind::Cactus),
            ("minecraft:freeze", DamageKind::Freeze),
            ("minecraft:hot_floor", DamageKind::HotFloor),
            ("minecraft:in_fire", DamageKind::InFire),
            ("minecraft:lava", DamageKind::Lava),
            ("minecraft:lightning_bolt", DamageKind::LightningBolt),
            ("minecraft:on_fire", DamageKind::OnFire),
            ("minecraft:sulfur_cube_hot", DamageKind::SulfurCubeHot),
        ];
        assert_eq!(ids, kinds.map(|(id, _)| id).to_vec());
        let tags = sunrise_entity_data::damage::test_generation(&[]);
        for (id, kind) in kinds {
            assert!(environmental(&Damage::of(kind), &tags), "{id}");
        }
        assert!(!environmental(&Damage::of(DamageKind::Drown), &tags));
    }
}

#[cfg(test)]
mod armadillo_scute_time_tests {
    use crate::entity_nbt::mob_from_nbt_with_random;
    use crate::mobs::{Mob, MobType};
    use std::{collections::HashMap, sync::Arc};
    use sunrise_core::nbt::Tag;
    use sunrise_core::random::{LegacyRandom, RandomSource};

    /// #15784: `Armadillo`'s constructor draws `scuteTime` from its own random, and
    /// `readAdditionalSaveData` replaces it only with a saved `scute_time`. A load without the
    /// key keeps the constructor's draw (never 0, #12559) and draws nothing more.
    #[test]
    #[ignore = "daily"]
    fn an_armadillo_loaded_without_scute_time_keeps_the_constructors_draw() {
        let ran = crate::mobs::world::with_test_world(&[], |_, all| {
            check(Arc::new(all.types["minecraft:armadillo"].clone()));
        });
        if !ran {
            eprintln!("Prepared mob data unavailable; the armadillo load did not run");
        }
    }

    fn check(armadillo: Arc<MobType>) {
        let types: HashMap<String, Arc<MobType>> =
            [("minecraft:armadillo".to_string(), armadillo.clone())].into();
        let random = || LegacyRandom::new(15_784);
        let built = Mob::with_random(armadillo, 0.0, random());
        assert!(
            (6000..12000).contains(&built.extra.egg_time),
            "the constructor's pickNextScuteDropTime: {}",
            built.extra.egg_time
        );
        for (saved, expected) in [(None, built.extra.egg_time), (Some(4321), 4321)] {
            let mut tag = Tag::compound([
                ("id", Tag::String("minecraft:armadillo".into())),
                (
                    "Pos",
                    Tag::List([0.5f64, 64.0, 0.5].map(|v| Tag::Double(v.to_bits())).into()),
                ),
            ]);
            if let (Some(t), Tag::Compound(map)) = (saved, &mut tag) {
                map.insert("scute_time".into(), Tag::Int(t));
            }
            let (_, mut loaded, _) =
                mob_from_nbt_with_random(&tag, &types, 1, None, random()).unwrap();
            assert_eq!(loaded.extra.egg_time, expected, "saved {saved:?}");
            // The random is where the constructor left it: the load drew nothing more.
            let mut after = built.random.clone();
            assert_eq!(
                loaded.random.next_int(),
                after.next_int(),
                "saved {saved:?}"
            );
        }
    }
}
