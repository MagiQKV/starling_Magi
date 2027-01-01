//! The `Brain`s of the sniffer (`SnifferAi`) and the ghastling
//! (`HappyGhastAi`), ported behaviour for behaviour: memories that expire,
//! the sensors and their scan rates, the activities and their
//! requirements, and the behaviours of each activity, started and ticked in
//! vanilla's order (priority, then the activity's slot in
//! `Brain.availableBehaviorsByPriority`'s hash map, then insertion order).
//!
//! The level random (`ServerLevel.getRandom`) times behaviours; the mob's
//! own random drives positions, sounds and jumps. `RunOne` shuffles with a
//! random of its own, seeded with the brain's `shuffle_seed` when it is
//! built.
use super::{
    Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, Species, Who,
    brain::{Timed, living_near},
    path::{Path, PathNode},
    sniffer,
};
use crate::health::DamageLevel;
use crate::store::base::{BaseFlags, EntityBase};
use sunrise_core::{
    geometry::Vec3,
    random::{LegacyRandom, RandomSource},
};

/// `MemorySlot.NEVER_EXPIRE`.
const NEVER: i64 = i64::MAX;

/// `MemorySlot`: a value and its time to live.
#[derive(Clone, Debug)]
pub struct Slot<T> {
    v: Option<T>,
    ttl: i64,
}
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            v: None,
            ttl: NEVER,
        }
    }
}
impl<T> Slot<T> {
    fn tick(&mut self) {
        if self.v.is_some() && self.ttl != NEVER {
            if self.ttl <= 0 {
                self.clear();
            } else {
                self.ttl -= 1;
            }
        }
    }
    pub fn set(&mut self, v: T) {
        self.v = Some(v);
        self.ttl = NEVER;
    }
    pub fn set_ttl(&mut self, v: T, ttl: i64) {
        self.v = Some(v);
        self.ttl = ttl;
    }
    pub fn set_opt(&mut self, v: Option<T>) {
        match v {
            Some(v) => self.set(v),
            None => self.clear(),
        }
    }
    pub fn clear(&mut self) {
        self.v = None;
        self.ttl = NEVER;
    }
    pub fn get(&self) -> Option<&T> {
        self.v.as_ref()
    }
    pub fn present(&self) -> bool {
        self.v.is_some()
    }
    /// `MemorySlot.timeToLive`: `i64::MAX` denotes a permanent memory.
    pub fn ttl(&self) -> i64 {
        self.ttl
    }
}
impl<T: Clone> Slot<T> {
    pub fn value(&self) -> Option<T> {
        self.v.clone()
    }
}
impl<T> Slot<Vec<T>> {
    /// `Brain.setMemory` of a collection: an empty one erases the memory.
    fn set_list(&mut self, v: Vec<T>) {
        if v.is_empty() {
            self.clear();
        } else {
            self.set(v);
        }
    }
}

/// `PositionTracker`: an entity (`EntityTracker`: at its eyes or feet, and
/// whether its block is the one at its eyes) or a block (`BlockPosTracker`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tracker {
    Entity {
        who: Who,
        eye: bool,
        block_eye: bool,
    },
    Block([i32; 3]),
}
impl Tracker {
    fn entity(who: Who, eye: bool) -> Self {
        Tracker::Entity {
            who,
            eye,
            block_eye: false,
        }
    }
    /// `currentPosition`.
    pub(super) fn position(&self, w: &MobWorld) -> Option<[f64; 3]> {
        match *self {
            Tracker::Entity { who, eye, .. } => w.target_info(who).map(|t| {
                [
                    t.position.x,
                    if eye { t.eye_y } else { t.position.y },
                    t.position.z,
                ]
            }),
            Tracker::Block(p) => Some([
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]),
        }
    }
    /// `currentBlockPosition`.
    fn block(&self, w: &MobWorld) -> Option<[i32; 3]> {
        match *self {
            Tracker::Entity { who, block_eye, .. } => w.target_info(who).map(|t| {
                if block_eye {
                    block_of(Vec3::new(t.position.x, t.eye_y, t.position.z))
                } else {
                    block_of(t.position)
                }
            }),
            Tracker::Block(p) => Some(p),
        }
    }
}
fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

/// `WalkTarget`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkTarget {
    pub target: Tracker,
    pub speed: f32,
    pub close: i32,
}
impl WalkTarget {
    /// `new WalkTarget(Vec3, ...)`: the block containing the point.
    fn point(p: [f64; 3], speed: f32, close: i32) -> Self {
        Self {
            target: Tracker::Block([
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ]),
            speed,
            close,
        }
    }
}

/// `NearestVisibleLivingEntities`: the nearby entities and a lazily filled
/// cache of `Sensor.isEntityTargetable`.
#[derive(Clone, Debug, Default)]
pub struct Visible {
    list: Vec<Who>,
    cache: Vec<(Who, bool)>,
}

/// The memories these brains register.
#[derive(Clone, Debug, Default)]
pub struct Memories {
    pub mobs: Slot<Vec<Who>>,
    pub visible_mobs: Slot<Visible>,
    pub nearest_players: Slot<Vec<Who>>,
    pub nearest_visible_player: Slot<Who>,
    pub nearest_visible_targetable_player: Slot<Who>,
    pub nearest_visible_targetable_players: Slot<Vec<Who>>,
    pub nearest_visible_adult: Slot<Who>,
    pub walk_target: Slot<WalkTarget>,
    pub look_target: Slot<Tracker>,
    pub breed_target: Slot<Who>,
    pub path: Slot<Path>,
    /// `HURT_BY`: whether the damage is one of `#panic_causes`.
    pub hurt_by: Slot<bool>,
    pub hurt_by_entity: Slot<Who>,
    pub cant_reach_walk_target_since: Slot<i64>,
    pub tempting_player: Slot<Who>,
    pub temptation_cooldown_ticks: Slot<i32>,
    pub is_panicking: Slot<bool>,
    pub sniffer_digging: Slot<bool>,
    pub sniffer_sniffing_target: Slot<[i32; 3]>,
    pub sniffer_happy: Slot<bool>,
    pub sniff_cooldown: Slot<()>,
    pub gaze_cooldown_ticks: Slot<i32>,
    pub transport_items_cooldown_ticks: Slot<i32>,
    pub nearest_attackable: Slot<Who>,
    pub attack_target: Slot<Who>,
    pub attack_cooling_down: Slot<bool>,
    pub hunting_cooldown: Slot<bool>,
    pub play_dead_ticks: Slot<i32>,
    pub visited_block_positions: Slot<Vec<[i32; 3]>>,
    pub unreachable_transport_block_positions: Slot<Vec<[i32; 3]>>,
    /// `DOORS_TO_CLOSE`: the doors it opened or passed through.
    pub doors_to_close: Slot<Vec<[i32; 3]>>,
}
impl Memories {
    fn tick(&mut self) {
        self.nearest_attackable.tick();
        self.attack_target.tick();
        self.attack_cooling_down.tick();
        self.hunting_cooldown.tick();
        self.play_dead_ticks.tick();
        self.mobs.tick();
        self.visible_mobs.tick();
        self.nearest_players.tick();
        self.nearest_visible_player.tick();
        self.nearest_visible_targetable_player.tick();
        self.nearest_visible_targetable_players.tick();
        self.nearest_visible_adult.tick();
        self.walk_target.tick();
        self.look_target.tick();
        self.breed_target.tick();
        self.path.tick();
        self.hurt_by.tick();
        self.hurt_by_entity.tick();
        self.cant_reach_walk_target_since.tick();
        self.tempting_player.tick();
        self.temptation_cooldown_ticks.tick();
        self.is_panicking.tick();
        self.sniffer_digging.tick();
        self.sniffer_sniffing_target.tick();
        self.sniffer_happy.tick();
        self.sniff_cooldown.tick();
        self.gaze_cooldown_ticks.tick();
        self.transport_items_cooldown_ticks.tick();
        self.visited_block_positions.tick();
        self.unreachable_transport_block_positions.tick();
        self.doors_to_close.tick();
    }
}

/// `Activity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Core,
    Fight,
    PlayDead,
    Idle,
    Sniff,
    Dig,
    Panic,
}
impl Act {
    pub fn name(self) -> &'static str {
        match self {
            Act::Core => "core",
            Act::Fight => "fight",
            Act::PlayDead => "play_dead",
            Act::Idle => "idle",
            Act::Sniff => "sniff",
            Act::Dig => "dig",
            Act::Panic => "panic",
        }
    }
}

/// Which brain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Axolotl,
    Sniffer,
    /// A happy ghast (the brain ticks while it is a ghastling).
    Ghastling,
    /// `CopperGolemAi`.
    CopperGolem,
    /// `TadpoleAi`.
    Tadpole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sensor {
    Living,
    AxolotlAttackables,
    AdultSameType,
    HurtBy,
    Players,
    Tempting,
    AdultAnyType,
}
impl Kind {
    /// `BRAIN_PROVIDER`'s sensors, in order (all scan every 20 ticks).
    fn sensors(self) -> &'static [Sensor] {
        match self {
            Kind::Axolotl => &[
                Sensor::Living,
                Sensor::AdultSameType,
                Sensor::HurtBy,
                Sensor::AxolotlAttackables,
                Sensor::Tempting,
            ],
            Kind::Sniffer => &[
                Sensor::Living,
                Sensor::HurtBy,
                Sensor::Players,
                Sensor::Tempting,
            ],
            Kind::Ghastling => &[
                Sensor::Living,
                Sensor::HurtBy,
                Sensor::Tempting,
                Sensor::AdultAnyType,
                Sensor::Players,
            ],
            Kind::CopperGolem => &[Sensor::Living, Sensor::HurtBy],
            // `Tadpole.SENSOR_TYPES`: the living entities, the players, what hurt it and
            // the frog food players hold.
            Kind::Tadpole => &[
                Sensor::Living,
                Sensor::Players,
                Sensor::HurtBy,
                Sensor::Tempting,
            ],
        }
    }
}

/// An animal's brain.
#[derive(Clone, Debug)]
pub struct Brain {
    pub(super) generation: u64,
    pub kind: Kind,
    pub mem: Memories,
    sensors: Vec<(Sensor, i64)>,
    /// The active non-core activity (`CORE` is always active).
    pub activity: Act,
    list: Vec<Entry>,
}
#[derive(Clone, Debug)]
struct Entry {
    prio: i32,
    act: Act,
    b: B,
}

fn brain(m: &Mob) -> Option<&Brain> {
    m.extra.animal_brain.as_deref()
}
fn brain_mut(m: &mut Mob) -> &mut Brain {
    m.extra
        .animal_brain
        .as_deref_mut()
        .expect("the animal brain is built before it is used")
}
pub(super) fn mem(m: &mut Mob) -> &mut Memories {
    &mut brain_mut(m).mem
}
pub(super) fn mem_ref(m: &Mob) -> Option<&Memories> {
    brain(m).map(|b| &b.mem)
}

/// The brain kind a mob has, if any.
pub fn kind_of(m: &Mob) -> Option<Kind> {
    kind_for_species(m.species())
}
fn kind_for_species(species: Species) -> Option<Kind> {
    match species {
        Species::Axolotl => Some(Kind::Axolotl),
        Species::Sniffer => Some(Kind::Sniffer),
        // Every happy ghast has the brain; only the ghastling's ticks.
        Species::HappyGhast => Some(Kind::Ghastling),
        Species::CopperGolem => Some(Kind::CopperGolem),
        Species::Tadpole => Some(Kind::Tadpole),
        _ => None,
    }
}

/// `Brain.Provider.makeBrain`: a new brain whose sensors' first scans are
/// delayed by draws from the mob's random, on its default activity (idle).
/// The gates shuffle with a random seeded with `shuffle_seed`.
pub fn init(m: &mut Mob, shuffle_seed: i64) {
    let Some(kind) = kind_of(m) else { return };
    // The copper golem's constructor: TRANSPORT_ITEMS_COOLDOWN_TICKS of
    // nextInt(60, 100).
    let cooldown =
        (kind == Kind::CopperGolem).then(|| 60 + m.random.next_int_bound(40).unwrap_or(0));
    let sensors = kind
        .sensors()
        .iter()
        .map(|s| (*s, i64::from(m.random.next_int_bound(20).unwrap_or(0))))
        .collect();
    let generation = m.next_brain_generation();
    let mut b = Brain {
        generation,
        kind,
        mem: Memories::default(),
        sensors,
        activity: Act::Idle,
        list: Vec::new(),
    };
    b.list = match kind {
        Kind::Axolotl => axolotl_package(shuffle_seed),
        Kind::Sniffer => sniffer_package(shuffle_seed),
        Kind::Ghastling => ghastling_package(shuffle_seed),
        Kind::CopperGolem => copper_golem_package(shuffle_seed),
        Kind::Tadpole => tadpole_package(shuffle_seed),
    };
    if let Some(c) = cooldown {
        b.mem.transport_items_cooldown_ticks.set(c);
    }
    m.extra.animal_brain = Some(Box::new(b));
    m.stage_brain_behaviors(super::mod_behaviors::BehaviorTarget::Animal(generation));
}

/// Ensure the animal's brain is initialized before a brain tick so any staged
/// `register_behaviors` dispatch can run on the owning `Game` first.
pub fn ensure_brain(m: &mut Mob, base: &EntityBase) {
    if brain(m).is_none() {
        let seed = i64::from(base.id.get());
        init(m, seed);
    }
}

/// A copper golem's `TRANSPORT_ITEMS_COOLDOWN_TICKS`, or none for 0.
pub fn set_transport_cooldown(m: &mut Mob, ticks: i32) {
    if m.extra.animal_brain.is_none() {
        return;
    }
    let slot = &mut mem(m).transport_items_cooldown_ticks;
    if ticks > 0 {
        slot.set(ticks);
    } else {
        slot.clear();
    }
}

/// The happy ghast grew up (`adultGhastSetup`): every running behaviour
/// stops (`Brain.stopAll`) and the memories are cleared; the brain no
/// longer ticks. A running mod behavior stops with its `stop` callback,
/// as `Brain.stopAll` reaches every running behavior's (#824); the
/// vanilla entries keep the port's own state reset.
pub fn grown_up(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld<'_>) {
    let Some(b) = m.extra.animal_brain.as_deref_mut() else {
        return;
    };
    let mut list = std::mem::take(&mut b.list);
    for e in list.iter_mut() {
        if let B::Mod(mod_e) = &mut e.b {
            if mod_e.running() {
                mod_e.do_stop(m, base, synced, w);
            }
            mod_e.reset();
        } else {
            e.b.reset();
        }
    }
    let b = m.extra.animal_brain.as_deref_mut();
    let Some(b) = b else { return };
    b.list = list;
    b.mem = Memories::default();
    m.nav_stop();
}

/// `AnimalMakeLove.start` on the partner's side: it remembers `partner`
/// as its breed target, looks at it and walks to it
/// (`BehaviorUtils.lockGazeAndWalkToEachOther`).
pub fn set_breed_partner(m: &mut Mob, partner: u32) {
    if m.extra.animal_brain.is_none() {
        return;
    }
    let who = Who::Mob(partner);
    mem(m).breed_target.set(who);
    lock_gaze_and_walk(
        m,
        who,
        if m.species() == Species::Axolotl {
            0.2
        } else {
            1.0
        },
        2,
    );
}

/// `AnimalMakeLove.tick` after the birth: the partner forgets this mob.
pub fn forget_breed_target(m: &mut Mob, partner: u32) {
    if m.extra.animal_brain.is_some() && mem(m).breed_target.value() == Some(Who::Mob(partner)) {
        mem(m).breed_target.clear();
    }
}
/// The partner's half of `lockGazeAndWalkToEachOther`.
pub fn lock_gaze(m: &mut Mob, partner: u32) {
    if m.extra.animal_brain.is_none() {
        return;
    }
    lock_gaze_and_walk(
        m,
        Who::Mob(partner),
        if m.species() == Species::Axolotl {
            0.2
        } else {
            1.0
        },
        2,
    );
}

/// What behaviours read and emit during a brain tick.
pub struct Bx<'a, 'w, 'l> {
    pub w: &'a MobWorld<'w>,
    pub base: &'a mut EntityBase,
    pub synced: &'a mut MobSyncedWork,
    pub level: &'a mut DamageLevel<'l>,
    pub events: &'a mut Vec<MobEvent>,
    pub now: i64,
}

impl Bx<'_, '_, '_> {
    /// `Behavior.tryStart`'s duration draw; a read-only level refuses and the behaviour does not start.
    fn begin(&mut self, t: &mut Timed) -> bool {
        let Ok(random) = self.level.random() else {
            return false;
        };
        t.begin(random, self.now);
        true
    }
}

/// Runs the animal brain without an owning Game to handle breeding in place.
pub fn tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    let _ = tick_until_birth(m, base, synced, w, level, events, false);
}

/// `Brain.tick` then `updateActivity` (from `customServerAiStep`).
pub(super) fn tick_until_birth(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    breed: bool,
) -> Option<(Box<MobEvent>, BrainBreed)> {
    if brain(m).is_none() {
        let seed = i64::from(base.id.get());
        init(m, seed);
        brain(m)?;
    }
    // forgetOutdatedMemories
    mem(m).tick();
    tick_sensors(m, base, synced.read(), w, level.damage_tags());
    let mut list = std::mem::take(&mut brain_mut(m).list);
    let mut cx = Bx {
        w,
        base,
        synced,
        level,
        events,
        now: w.game_time,
    };
    for e in list.iter_mut() {
        let active = e.act == Act::Core || e.act == brain_mut(m).activity;
        if active && !e.b.running() {
            e.b.try_start(m, &mut cx);
        }
    }
    brain_mut(m).list = list;
    tick_running(m, &mut cx, 0, breed)
}

#[derive(Debug)]
pub(super) struct BrainBreed(usize);

pub(super) fn resume_after_birth(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    paused: BrainBreed,
) -> Option<(Box<MobEvent>, BrainBreed)> {
    tick_running(
        m,
        &mut Bx {
            w,
            base,
            synced,
            level,
            events,
            now: w.game_time,
        },
        paused.0,
        true,
    )
}

fn tick_running(
    m: &mut Mob,
    cx: &mut Bx<'_, '_, '_>,
    start: usize,
    breed: bool,
) -> Option<(Box<MobEvent>, BrainBreed)> {
    let mut list = std::mem::take(&mut brain_mut(m).list);
    for (slot, e) in list.iter_mut().enumerate().skip(start) {
        if !e.b.running() {
            continue;
        }
        let before = cx.events.len();
        e.b.tick_or_stop(m, cx);
        if breed
            && cx.events.len() > before
            && matches!(cx.events.last(), Some(MobEvent::Breed { .. }))
        {
            let event = Box::new(cx.events.pop().unwrap());
            brain_mut(m).list = list;
            return Some((event, BrainBreed(slot + 1)));
        }
    }
    brain_mut(m).list = list;
    update_activity(m, cx.base, cx.synced.read(), cx.w);
    m.ai.panicking = is_panicking(m);
    if m.species() == Species::Axolotl {
        m.extra.axolotl.playing_dead = mem(m)
            .play_dead_ticks
            .value()
            .is_some_and(|ticks| ticks > 0);
        m.ai.target = mem(m).attack_target.value();
    }
    None
}

/// `SnifferAi.updateActivity` / `HappyGhastAi.updateActivity`:
/// `setActiveActivityToFirstValid`.
fn update_activity(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) {
    if brain_mut(m).kind == Kind::Axolotl {
        let target = mem(m).attack_target.value();
        let clearing = brain_mut(m).activity == Act::Fight
            && mem(m).play_dead_ticks.present()
            && target.is_some();
        let change = clearing.then(|| w.change_target(m, base, synced, true, None));
        update_axolotl_activity(brain_mut(m));
        if let Some(change) = change {
            let target = match change {
                super::TargetChange::Keep => target,
                super::TargetChange::Set(next) => next,
            };
            mem(m).attack_target.set_opt(target);
        }
        return;
    }
    let b = brain_mut(m);
    let mm = &b.mem;
    let order: &[Act] = match b.kind {
        Kind::Sniffer => &[Act::Dig, Act::Sniff, Act::Idle],
        Kind::Ghastling => &[Act::Panic, Act::Idle],
        // `TadpoleAi.updateActivity`: `setActiveActivityToFirstValid(IDLE)`.
        Kind::CopperGolem | Kind::Tadpole => &[Act::Idle],
        Kind::Axolotl => unreachable!(),
    };
    for &a in order {
        let ok = match a {
            Act::Dig => {
                !mm.is_panicking.present()
                    && !mm.walk_target.present()
                    && mm.sniffer_digging.present()
            }
            Act::Sniff => {
                !mm.is_panicking.present()
                    && mm.sniffer_sniffing_target.present()
                    && mm.walk_target.present()
            }
            Act::Idle => b.kind != Kind::Sniffer || !mm.sniffer_digging.present(),
            Act::Panic => mm.is_panicking.present(),
            Act::Core => true,
            Act::Fight | Act::PlayDead => false,
        };
        if ok {
            b.activity = a;
            break;
        }
    }
}

/// `PathfinderMob.isPanicking` for a mob with this brain.
pub fn is_panicking(m: &Mob) -> bool {
    mem_ref(m).is_some_and(|mm| mm.is_panicking.present())
}
/// `Sniffer.isTempted`.
pub fn is_tempted(m: &Mob) -> bool {
    mem_ref(m).is_some_and(|mm| mm.tempting_player.present())
}
/// The explored positions are the sniffer's `SNIFFER_EXPLORED_POSITIONS`.
const EXPLORED_MAX: usize = 20;

// ---- Sensors ------------------------------------------------------------

fn tick_sensors(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    tags: &sunrise_game_data::tags::TagGeneration,
) {
    let n = brain_mut(m).sensors.len();
    for i in 0..n {
        let (sensor, fire) = {
            let s = &mut brain_mut(m).sensors[i];
            s.1 -= 1;
            if s.1 <= 0 {
                s.1 = 20;
                (s.0, true)
            } else {
                (s.0, false)
            }
        };
        if !fire {
            continue;
        }
        match sensor {
            Sensor::Living => sense_living(m, base, w),
            Sensor::AxolotlAttackables => sense_axolotl_attackables(m, base, w),
            Sensor::AdultSameType => {
                let found = find_closest(m, base, w, |m, who| match who {
                    Who::Mob(id) => w
                        .seen(id)
                        .is_some_and(|s| !s.baby && s.species == m.species()),
                    _ => false,
                });
                mem(m).nearest_visible_adult.set_opt(found);
            }
            Sensor::HurtBy => sense_hurt(m, base, w, tags),
            Sensor::Players => sense_players(m, base, synced, w),
            Sensor::Tempting => sense_tempting(m, base, w),
            Sensor::AdultAnyType => sense_adult(m, base, w),
        }
    }
}
/// `NearestLivingEntitySensor`: everything alive within the follow range,
/// nearest first.
fn sense_living(m: &mut Mob, base: &EntityBase, w: &MobWorld) {
    let list = living_near(m, base, w);
    let mm = mem(m);
    mm.mobs.set_list(list.clone());
    mm.visible_mobs.set(Visible {
        list,
        cache: Vec::new(),
    });
}
/// `Sensor.isEntityTargetable`: `TargetingConditions.forNonCombat()` within
/// the follow range, in sight.
fn targetable(m: &mut Mob, base: &EntityBase, w: &MobWorld, who: Who) -> bool {
    let range = m.attrs.follow_range;
    match who {
        Who::Player => {
            // TargetingConditions.forNonCombat(): in range (scaled by the
            // player's visibility, at least 2) and in sight.
            let Some(p) = w.selected_player() else {
                return false;
            };
            if !p.alive || p.spectator {
                return false;
            }
            let r = (range
                * w.player_visibility(p, base.id.get(), p.visibility_percent(m.species())))
            .max(2.0);
            m.distance_sqr(base, p.position) <= r * r && m.sees(base, w, who)
        }
        Who::Mob(id) => {
            let Some(s) = w.seen(id) else { return false };
            s.alive && m.distance_sqr(base, s.position) <= range * range && m.sees(base, w, who)
        }
    }
}
/// The visible-entities memory's line-of-sight test, cached per memory.
fn visible_test(m: &mut Mob, base: &EntityBase, w: &MobWorld, who: Who) -> bool {
    match mem_ref(m).and_then(|mm| mm.visible_mobs.get()) {
        Some(v) => {
            if let Some(&(_, r)) = v.cache.iter().find(|(k, _)| *k == who) {
                return r;
            }
        }
        None => return false,
    }
    let r = targetable(m, base, w, who);
    if let Some(v) = mem(m).visible_mobs.v.as_mut() {
        v.cache.push((who, r));
    }
    r
}
/// `NearestVisibleLivingEntities.findClosest`.
fn find_closest(
    m: &mut Mob,
    base: &EntityBase,
    w: &MobWorld,
    filter: impl Fn(&Mob, Who) -> bool,
) -> Option<Who> {
    let list = mem_ref(m)?.visible_mobs.get()?.list.clone();
    list.into_iter()
        .find(|&who| filter(m, who) && visible_test(m, base, w, who))
}
/// `NearestVisibleLivingEntities.contains(entity)`.
fn visible_contains(m: &mut Mob, base: &EntityBase, w: &MobWorld, who: Who) -> bool {
    let listed = mem_ref(m)
        .and_then(|mm| mm.visible_mobs.get())
        .is_some_and(|v| v.list.contains(&who));
    listed && visible_test(m, base, w, who)
}
/// `PlayerSensor`.
fn sense_players(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) {
    let range = m.attrs.follow_range;
    let near = w
        .selected_player()
        .is_some_and(|p| !p.spectator && m.distance_sqr(base, p.position) < range * range);
    let players: Vec<Who> = if near { vec![Who::Player] } else { vec![] };
    let visible: Vec<Who> = players
        .iter()
        .copied()
        .filter(|&p| targetable(m, base, w, p))
        .collect();
    let attackable: Vec<Who> = visible
        .iter()
        .copied()
        .filter(|_| m.can_target_player(base, synced, w, range, true))
        .collect();
    let mm = mem(m);
    mm.nearest_players.set_list(players);
    mm.nearest_visible_player.set_opt(visible.first().copied());
    mm.nearest_visible_targetable_players
        .set_list(attackable.clone());
    mm.nearest_visible_targetable_player
        .set_opt(attackable.first().copied());
}
/// `HurtBySensor`: the last damage (forgotten 40 ticks after) and who did it.
fn sense_hurt(
    m: &mut Mob,
    base: &EntityBase,
    w: &MobWorld,
    tags: &sunrise_game_data::tags::TagGeneration,
) {
    let age = i64::from(base.tick_count);
    let last = m
        .last_damage
        .as_ref()
        .filter(|(_, t)| age - t <= 40)
        .map(|(d, _)| {
            (
                d.attacker,
                d.has(sunrise_game_data::tags::DamageTypeTag::PanicCauses, tags),
            )
        });
    let mm = mem(m);
    if let Some((by, panic)) = last {
        mm.hurt_by.set(panic);
        if let Some(by) = by {
            mm.hurt_by_entity.set(by);
        }
    } else {
        mm.hurt_by.clear();
    }
    if let Some(who) = mm.hurt_by_entity.value()
        && !w.target_info(who).is_some_and(|t| t.alive)
    {
        mm.hurt_by_entity.clear();
    }
}
/// `TemptingSensor.forAnimal`: the nearest player within the tempt range
/// holding the animal's food (and not riding it).
fn sense_tempting(m: &mut Mob, base: &EntityBase, w: &MobWorld) {
    // Attributes.TEMPT_RANGE: 10 for animals, 16 for the happy ghast.
    let range = if m.species() == Species::HappyGhast {
        16.0
    } else {
        10.0
    };
    let food = &m.kind.food;
    let holds = |item: &Option<std::sync::Arc<str>>| {
        item.as_deref()
            .is_some_and(|i| food.iter().any(|f| f.as_str() == i))
    };
    let tempting = w.selected_player().is_some_and(|p| {
        p.alive
            && !p.spectator
            && m.distance_sqr(base, p.position) <= range * range
            && (holds(&p.main_hand) || holds(&p.off_hand))
            && m.rider.is_none()
    });
    mem(m)
        .tempting_player
        .set_opt(tempting.then_some(Who::Player));
}
/// `AdultSensorAnyType`: the nearest visible adult of a followable friendly
/// type.
fn sense_adult(m: &mut Mob, base: &EntityBase, w: &MobWorld) {
    if !mem(m).visible_mobs.present() {
        return;
    }
    let found = find_closest(m, base, w, |_, who| match who {
        Who::Mob(id) => w
            .seen(id)
            .is_some_and(|s| !s.baby && followable_friendly(s.species)),
        Who::Player => false,
    });
    mem(m).nearest_visible_adult.set_opt(found);
}
/// `#followable_friendly_mobs`.
fn followable_friendly(s: Species) -> bool {
    matches!(
        s,
        Species::Camel
            | Species::Cat
            | Species::Chicken
            | Species::Cow
            | Species::Donkey
            | Species::Fox
            | Species::Goat
            | Species::HappyGhast
            | Species::Horse
            | Species::SkeletonHorse
            | Species::Llama
            | Species::Mule
            | Species::Ocelot
            | Species::Panda
            | Species::Parrot
            | Species::Pig
            | Species::PolarBear
            | Species::Rabbit
            | Species::Sheep
            | Species::Sniffer
            | Species::Strider
            | Species::Villager
            | Species::Wolf
    )
}

// ---- Behaviours ------------------------------------------------------------

/// `RunOne`: shuffles its children by weight and starts the first that can.
#[derive(Clone, Debug)]
struct Gate {
    running: bool,
    shuffle: bool,
    try_all: bool,
    random: LegacyRandom,
    kids: Vec<(B, i32, f64)>,
    /// The gate's memory requirements.
    when: Option<fn(&Memories) -> bool>,
}
impl Gate {
    fn run_one(seed: i64, kids: Vec<(B, i32)>) -> Self {
        Self {
            running: false,
            shuffle: true,
            try_all: false,
            random: LegacyRandom::new(seed),
            kids: kids.into_iter().map(|(b, w)| (b, w, 0.0)).collect(),
            when: None,
        }
    }
    fn when(mut self, f: fn(&Memories) -> bool) -> Self {
        self.when = Some(f);
        self
    }
    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        if let Some(f) = self.when
            && !f(mem(m))
        {
            return false;
        }
        self.running = true;
        // ShufflingList.shuffle: a fresh weight for each entry in the
        // current order, then a stable sort.
        if self.shuffle {
            for k in &mut self.kids {
                let r = self.random.next_float();
                k.2 = -sunrise_core::jmath::pow(f64::from(r), f64::from(1.0_f32 / k.1 as f32));
            }
            self.kids.sort_by(|a, b| a.2.total_cmp(&b.2));
        }
        for k in &mut self.kids {
            if !k.0.running() && k.0.try_start(m, cx) && !self.try_all {
                break;
            }
        }
        true
    }
    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        for k in &mut self.kids {
            if k.0.running() {
                k.0.tick_or_stop(m, cx);
            }
        }
        if !self.kids.iter().any(|k| k.0.running()) {
            self.do_stop(m, cx);
        }
    }
    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        self.running = false;
        for k in &mut self.kids {
            if k.0.running() {
                k.0.do_stop(m, cx);
            }
        }
    }
}

#[derive(Clone, Debug)]
enum B {
    AxolotlAction {
        action: AxolotlAction,
        running: bool,
        until: i64,
    },
    PlayDead(Timed),
    Swim(Timed),
    /// `AnimalPanic`: flying (`AirAndWaterRandomPos`) or on land, and
    /// whether the sniffer's override resets its sniffing first.
    AnimalPanic {
        t: Timed,
        fly: bool,
        speed: f32,
    },
    MoveToTargetSink {
        t: Timed,
        cooldown: i32,
        path: Option<Path>,
        last_target: Option<[i32; 3]>,
        speed: f32,
    },
    CountDownTemptation(Timed),
    MakeLove {
        t: Timed,
        spawn_at: i64,
    },
    /// `FollowTemptation` and how close is close enough.
    FollowTemptation {
        t: Timed,
        look_in_the_eyes: bool,
    },
    LookAtTargetSink(Timed),
    FeelingHappy(Timed),
    Digging(Timed),
    FinishedDigging(Timed),
    Searching(Timed),
    Scenting(Timed),
    Sniffing(Timed),
    DoNothing(Timed),
    /// `SetWalkTargetFromLookTarget.create(speed, close)`.
    WalkToLookTarget {
        running: bool,
        speed: f32,
        close: i32,
    },
    /// `SetEntityLookTarget.create(EntityType.PLAYER, 6)`.
    LookAtPlayer(bool),
    /// `RandomStroll.stroll` or `RandomStroll.fly`.
    Stroll {
        running: bool,
        fly: bool,
        speed: f32,
        /// Horizontal and vertical range (land strolls).
        range: (i32, i32),
    },
    /// `BabyFollowAdult.create(3..16, 1.1, memory, true)`: the nearest
    /// visible player or adult.
    FollowAdult {
        running: bool,
        player: bool,
    },
    /// A mod's behavior (#824), wrapped by `mod_behaviors`.
    Mod(super::mod_behaviors::ModBehavior),
    Gate(Box<Gate>),
    /// `CountDownCooldownTicks(GAZE_COOLDOWN_TICKS)` and
    /// `(TRANSPORT_ITEMS_COOLDOWN_TICKS)`.
    CountDownGaze(Timed),
    CountDownTransport(Timed),
    /// `SetEntityLookTargetSometimes.create(PLAYER, 6, 40..80)`: running,
    /// and the ticker's ticks until the next start.
    LookAtPlayerSometimes(bool, i32),
    /// `InteractWithDoor.create()`: opens the doors on the path and closes
    /// the ones it has passed.
    InteractWithDoor {
        running: bool,
        last_node: Option<PathNode>,
        cooldown: i32,
    },
    /// `TransportItemsBetweenContainers`.
    Transport(Box<super::transport_items::Transport>),
}

impl B {
    fn running(&self) -> bool {
        match self {
            B::PlayDead(t)
            | B::Swim(t)
            | B::AnimalPanic { t, .. }
            | B::MoveToTargetSink { t, .. }
            | B::CountDownTemptation(t)
            | B::MakeLove { t, .. }
            | B::FollowTemptation { t, .. }
            | B::LookAtTargetSink(t)
            | B::FeelingHappy(t)
            | B::Digging(t)
            | B::FinishedDigging(t)
            | B::Searching(t)
            | B::Scenting(t)
            | B::Sniffing(t)
            | B::DoNothing(t)
            | B::CountDownGaze(t)
            | B::CountDownTransport(t) => t.running,
            B::Transport(x) => x.running,
            B::LookAtPlayerSometimes(running, _) => *running,
            B::InteractWithDoor { running, .. } => *running,
            B::AxolotlAction { running, .. }
            | B::WalkToLookTarget { running, .. }
            | B::LookAtPlayer(running)
            | B::Stroll { running, .. }
            | B::FollowAdult { running, .. } => *running,
            B::Mod(e) => e.running(),
            B::Gate(g) => g.running,
        }
    }
    /// Stopped without its stop effects (the memories they would touch are
    /// cleared with the rest).
    fn reset(&mut self) {
        match self {
            B::PlayDead(t)
            | B::Swim(t)
            | B::AnimalPanic { t, .. }
            | B::CountDownTemptation(t)
            | B::MakeLove { t, .. }
            | B::FollowTemptation { t, .. }
            | B::LookAtTargetSink(t)
            | B::FeelingHappy(t)
            | B::Digging(t)
            | B::FinishedDigging(t)
            | B::Searching(t)
            | B::Scenting(t)
            | B::Sniffing(t)
            | B::DoNothing(t)
            | B::CountDownGaze(t)
            | B::CountDownTransport(t) => t.running = false,
            B::Transport(x) => x.running = false,
            B::MoveToTargetSink { t, path, .. } => {
                t.running = false;
                *path = None;
            }
            B::Gate(g) => {
                g.running = false;
                for k in &mut g.kids {
                    k.0.reset();
                }
            }
            B::Mod(e) => e.reset(),
            _ => self.set_one_shot(false),
        }
    }
    /// A one-shot (`OneShot`) runs only until its first tick.
    fn one_shot(&self) -> bool {
        matches!(
            self,
            B::AxolotlAction { .. }
                | B::WalkToLookTarget { .. }
                | B::LookAtPlayer(_)
                | B::LookAtPlayerSometimes(..)
                | B::InteractWithDoor { .. }
                | B::Stroll { .. }
                | B::FollowAdult { .. }
        )
    }
    fn set_one_shot(&mut self, on: bool) {
        match self {
            B::AxolotlAction { running, .. }
            | B::WalkToLookTarget { running, .. }
            | B::LookAtPlayer(running)
            | B::LookAtPlayerSometimes(running, _)
            | B::InteractWithDoor { running, .. }
            | B::Stroll { running, .. }
            | B::FollowAdult { running, .. } => *running = on,
            _ => {}
        }
    }

    /// `BehaviorControl.tryStart`.
    fn try_start(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        if self.one_shot() {
            let ok = self.trigger(m, cx);
            if ok {
                self.set_one_shot(true);
            }
            return ok;
        }
        let now = cx.now;
        match self {
            B::Gate(g) => g.try_start(m, cx),
            B::Mod(e) => {
                let Ok(random) = cx.level.random() else {
                    return false;
                };
                e.try_start(m, cx.base, cx.synced.read(), cx.w, random, cx.now)
            }
            B::PlayDead(t) => {
                if !cx.base.flags.contains(BaseFlags::IN_WATER)
                    || !mem(m).play_dead_ticks.present()
                    || !mem(m).hurt_by_entity.present()
                {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                mem(m).walk_target.clear();
                mem(m).look_target.clear();
                m.add_effect(cx.synced, "minecraft:regeneration", 200, 0);
                true
            }
            B::Swim(t) => {
                if !swim_condition(m, cx.base) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::AnimalPanic { t, .. } => {
                let mm = mem(m);
                if !(mm.hurt_by.get() == Some(&true) || mm.is_panicking.present()) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                if brain_mut(m).kind == Kind::Sniffer {
                    reset_sniffing(m, cx);
                }
                let mm = mem(m);
                mm.is_panicking.set(true);
                mm.walk_target.clear();
                m.nav_stop();
                true
            }
            B::MoveToTargetSink {
                t,
                cooldown,
                path,
                last_target,
                speed,
            } => {
                let mm = mem(m);
                if mm.path.present() || !mm.walk_target.present() {
                    return false;
                }
                if *cooldown > 0 {
                    *cooldown -= 1;
                    return false;
                }
                let walk = mm.walk_target.value().unwrap();
                let reached = reached(cx.base, cx.w, &walk);
                if !reached && compute_path(m, cx, &walk, path, speed) {
                    *last_target = walk.target.block(cx.w);
                    if !cx.begin(t) {
                        return false;
                    }
                    mem(m).path.set_opt(path.clone());
                    m.nav_move_to_path(cx.base, cx.w, path.clone(), f64::from(*speed));
                    return true;
                }
                let mm = mem(m);
                mm.walk_target.clear();
                if reached {
                    mm.cant_reach_walk_target_since.clear();
                }
                false
            }
            B::CountDownTemptation(t) => {
                if !mem(m).temptation_cooldown_ticks.present() {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::CountDownGaze(t) => {
                if !mem(m).gaze_cooldown_ticks.present() {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::CountDownTransport(t) => {
                if !mem(m).transport_items_cooldown_ticks.present() {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::Transport(x) => x.try_start(m, cx),
            B::MakeLove { t, spawn_at } => {
                let mm = mem(m);
                if !mm.visible_mobs.present()
                    || mm.breed_target.present()
                    || mm.is_panicking.present()
                {
                    return false;
                }
                if m.extra.in_love <= 0 {
                    return false;
                }
                let Some(partner) = breed_partner(m, cx.base, cx.w) else {
                    return false;
                };
                if !cx.begin(t) {
                    return false;
                }
                if brain_mut(m).kind == Kind::Sniffer {
                    reset_sniffing(m, cx);
                }
                mem(m).breed_target.set(partner);
                if let Who::Mob(id) = partner {
                    cx.events.push(MobEvent::BreedTarget {
                        mob: id,
                        partner: cx.base.id.get(),
                    });
                }
                let speed = if m.species() == Species::Axolotl {
                    0.2
                } else {
                    1.0
                };
                lock_gaze_and_walk(m, partner, speed, 2);
                *spawn_at = now + 60 + i64::from(m.random.next_int_bound(50).unwrap_or(0));
                true
            }
            B::FollowTemptation { t, .. } => {
                let mm = mem(m);
                if mm.temptation_cooldown_ticks.present()
                    || !mm.tempting_player.present()
                    || mm.breed_target.present()
                    || mm.is_panicking.present()
                {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                if brain_mut(m).kind == Kind::Sniffer {
                    reset_sniffing(m, cx);
                }
                true
            }
            B::LookAtTargetSink(t) => {
                if !mem(m).look_target.present() {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::FeelingHappy(t) => {
                if !mem(m).sniffer_happy.present() {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::FEELING_HAPPY);
                true
            }
            B::Digging(t) => {
                let mm = mem(m);
                if mm.is_panicking.present()
                    || mm.walk_target.present()
                    || !mm.sniffer_digging.present()
                    || mm.sniff_cooldown.present()
                {
                    return false;
                }
                if !can_sniff(m, cx.base) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::DIGGING);
                true
            }
            B::FinishedDigging(t) => {
                let mm = mem(m);
                if mm.is_panicking.present()
                    || mm.walk_target.present()
                    || !mm.sniffer_digging.present()
                    || !mm.sniff_cooldown.present()
                {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::RISING);
                true
            }
            B::Searching(t) => {
                let mm = mem(m);
                if !mm.walk_target.present()
                    || mm.is_panicking.present()
                    || !mm.sniffer_sniffing_target.present()
                {
                    return false;
                }
                if !can_sniff(m, cx.base) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::SEARCHING);
                true
            }
            B::Scenting(t) => {
                let mm = mem(m);
                if mm.is_panicking.present()
                    || mm.sniffer_digging.present()
                    || mm.sniffer_sniffing_target.present()
                    || mm.sniffer_happy.present()
                    || mm.breed_target.present()
                {
                    return false;
                }
                if is_tempted(m) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::SCENTING);
                true
            }
            B::Sniffing(t) => {
                let mm = mem(m);
                if mm.walk_target.present()
                    || mm.sniffer_sniffing_target.present()
                    || mm.sniff_cooldown.present()
                {
                    return false;
                }
                if m.is_baby() || !can_sniff(m, cx.base) {
                    return false;
                }
                if !cx.begin(t) {
                    return false;
                }
                transition(m, cx, sniffer::SNIFFING);
                true
            }
            B::DoNothing(t) => {
                if !cx.begin(t) {
                    return false;
                }
                true
            }
            B::AxolotlAction { .. }
            | B::WalkToLookTarget { .. }
            | B::LookAtPlayer(_)
            | B::LookAtPlayerSometimes(..)
            | B::InteractWithDoor { .. }
            | B::Stroll { .. }
            | B::FollowAdult { .. } => unreachable!("one-shots trigger"),
        }
    }

    /// A one-shot's trigger.
    fn trigger(&mut self, m: &mut Mob, cx: &mut Bx) -> bool {
        match *self {
            B::AxolotlAction {
                action,
                ref mut until,
                ..
            } => axolotl_action(m, cx, action, until),
            B::WalkToLookTarget { speed, close, .. } => {
                let mm = mem(m);
                if mm.walk_target.present() {
                    return false;
                }
                let Some(look) = mm.look_target.value() else {
                    return false;
                };
                mm.walk_target.set(WalkTarget {
                    target: look,
                    speed,
                    close,
                });
                true
            }
            B::LookAtPlayer(_) => {
                let mm = mem(m);
                if mm.look_target.present() || !mm.visible_mobs.present() {
                    return false;
                }
                let w = cx.w;
                let at = cx.base.position();
                let found = find_closest(m, cx.base, w, |m, who| {
                    who == Who::Player
                        && w.target_info(who)
                            .is_some_and(|t| t.position.distance_squared(at) <= 36.0)
                        && m.rider.is_none()
                });
                let Some(t) = found else { return false };
                mem(m).look_target.set(Tracker::entity(t, true));
                true
            }
            B::InteractWithDoor {
                ref mut last_node,
                ref mut cooldown,
                ..
            } => {
                if !mem(m).path.present() {
                    return false;
                }
                let Some(path) = m.ai.nav.path.clone() else {
                    return false;
                };
                if path.next == 0 || path.is_done() {
                    return false;
                }
                let next = path.next_node();
                if *last_node == Some(next) {
                    *cooldown = 20;
                } else {
                    *cooldown -= 1;
                    if *cooldown > 0 {
                        return false;
                    }
                }
                *last_node = Some(next);
                let from = path.nodes[path.next - 1];
                interact_with_doors(m, cx, from, next);
                true
            }
            B::LookAtPlayerSometimes(_, ref mut ticks) => {
                let mm = mem(m);
                if mm.look_target.present() || !mm.visible_mobs.present() {
                    return false;
                }
                let w = cx.w;
                let at = cx.base.position();
                let found = find_closest(m, cx.base, w, |_, who| {
                    who == Who::Player
                        && w.target_info(who)
                            .is_some_and(|t| t.position.distance_squared(at) <= 36.0)
                });
                let Some(t) = found else { return false };
                // Ticker.tickDownAndCheck (UniformInt 40..80 on the level random).
                if *ticks == 0 {
                    let Ok(random) = cx.level.random() else {
                        return false;
                    };
                    *ticks = if matches!(m.species(), Species::Axolotl | Species::Tadpole) {
                        30 + random.next_int_bound(31).unwrap_or(0) - 1
                    } else {
                        40 + random.next_int_bound(41).unwrap_or(0) - 1
                    };
                    return false;
                }
                *ticks -= 1;
                if *ticks != 0 {
                    return false;
                }
                mem(m).look_target.set(Tracker::entity(t, true));
                true
            }
            B::Stroll {
                fly, speed, range, ..
            } => {
                if m.species() == Species::Axolotl && cx.base.flags.contains(BaseFlags::IN_WATER) {
                    return false;
                }
                if mem(m).walk_target.present() {
                    return false;
                }
                let pos = if fly {
                    let view = m.view_vector(m.server_old());
                    m.air_and_water_random_pos(cx.base, cx.w, 10, 7, -2, view[0], view[2])
                } else {
                    m.land_random_pos(cx.base, cx.w, range.0, range.1)
                };
                mem(m)
                    .walk_target
                    .set_opt(pos.map(|p| WalkTarget::point(p, speed, 0)));
                true
            }
            B::FollowAdult { player, .. } => {
                let mm = mem(m);
                let adult = if player {
                    mm.nearest_visible_player.value()
                } else {
                    mm.nearest_visible_adult.value()
                };
                let Some(adult) = adult else { return false };
                if mm.walk_target.present() || !m.is_baby() {
                    return false;
                }
                let Some(at) = cx.w.target_info(adult) else {
                    return false;
                };
                // closerThan(adult, 17) && !closerThan(adult, 3)
                let d = m.distance_sqr(cx.base, at.position);
                let min = if m.species() == Species::Axolotl {
                    5.0
                } else {
                    3.0
                };
                if !(min * min..17.0 * 17.0).contains(&d) {
                    return false;
                }
                let speed = if m.species() == Species::Axolotl {
                    axolotl_speed(m, cx.base, true)
                } else {
                    1.1
                };
                let close = if m.species() == Species::Axolotl {
                    4
                } else {
                    2
                };
                let eyes = m.species() != Species::Axolotl;
                let mm = mem(m);
                mm.walk_target.set(WalkTarget {
                    target: Tracker::Entity {
                        who: adult,
                        eye: eyes,
                        block_eye: eyes,
                    },
                    speed,
                    close,
                });
                mm.look_target.set(Tracker::Entity {
                    who: adult,
                    eye: true,
                    block_eye: eyes,
                });
                true
            }
            _ => false,
        }
    }

    /// `BehaviorControl.tickOrStop`.
    fn tick_or_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot() {
            self.set_one_shot(false);
            return;
        }
        let now = cx.now;
        match self {
            B::AxolotlAction { .. } => {}
            B::PlayDead(t) => {
                if t.timed_out(now)
                    || !cx.base.flags.contains(BaseFlags::IN_WATER)
                    || !mem(m).play_dead_ticks.present()
                {
                    self.do_stop(m, cx);
                }
            }
            B::Gate(g) => g.tick_or_stop(m, cx),
            B::Mod(e) => e.tick_or_stop(m, cx.base, cx.synced.read(), cx.w, cx.now),
            B::Swim(t) => {
                if t.timed_out(now) || !swim_condition(m, cx.base) {
                    self.do_stop(m, cx);
                } else if m.random.next_float() < 0.8 {
                    m.ai.jump = true;
                }
            }
            B::AnimalPanic { t, fly, speed } => {
                if t.timed_out(now) {
                    self.do_stop(m, cx);
                    return;
                }
                if m.ai.nav.is_done() {
                    let pos = panic_pos(m, cx.base, cx.w, *fly);
                    if let Some(p) = pos {
                        mem(m).walk_target.set(WalkTarget::point(p, *speed, 0));
                    }
                }
            }
            B::MoveToTargetSink {
                t,
                path,
                last_target,
                speed,
                ..
            } => {
                let still = path.is_some()
                    && last_target.is_some()
                    && mem(m)
                        .walk_target
                        .value()
                        .is_some_and(|walk| !m.ai.nav.is_done() && !reached(cx.base, cx.w, &walk));
                if t.timed_out(now) || !still {
                    self.do_stop(m, cx);
                    return;
                }
                let new_path = m.ai.nav.path.clone();
                if !same_path(path.as_ref(), new_path.as_ref()) {
                    *path = new_path.clone();
                    mem(m).path.set_opt(new_path.clone());
                }
                if new_path.is_some()
                    && let Some(last) = *last_target
                    && let Some(walk) = mem(m).walk_target.value()
                    && let Some(now_target) = walk.target.block(cx.w)
                {
                    let d = dist_sqr(now_target, last);
                    if d > 4 && compute_path(m, cx, &walk, path, speed) {
                        *last_target = Some(now_target);
                        mem(m).path.set_opt(path.clone());
                        m.nav_move_to_path(cx.base, cx.w, path.clone(), f64::from(*speed));
                    }
                }
            }
            B::CountDownTemptation(_) => {
                let v = mem(m).temptation_cooldown_ticks.value();
                match v {
                    Some(v) if v > 0 => mem(m).temptation_cooldown_ticks.set(v - 1),
                    _ => self.do_stop(m, cx),
                }
            }
            B::CountDownGaze(_) => {
                let v = mem(m).gaze_cooldown_ticks.value();
                match v {
                    Some(v) if v > 0 => mem(m).gaze_cooldown_ticks.set(v - 1),
                    _ => self.do_stop(m, cx),
                }
            }
            B::CountDownTransport(_) => {
                let v = mem(m).transport_items_cooldown_ticks.value();
                match v {
                    Some(v) if v > 0 => mem(m).transport_items_cooldown_ticks.set(v - 1),
                    _ => self.do_stop(m, cx),
                }
            }
            B::Transport(x) => x.tick_or_stop(m, cx),
            B::MakeLove { spawn_at, .. } => {
                let Some(partner) = mem(m).breed_target.value() else {
                    self.do_stop(m, cx);
                    return;
                };
                let ok = cx.w.target_info(partner).is_some_and(|t| t.alive)
                    && can_mate_with(m, cx.w, partner)
                    && visible_contains(m, cx.base, cx.w, partner)
                    && now <= *spawn_at
                    && !is_panicking(m)
                    && !partner_panicking(cx.w, partner);
                if !ok {
                    self.do_stop(m, cx);
                    return;
                }
                lock_gaze_and_walk(
                    m,
                    partner,
                    if m.species() == Species::Axolotl {
                        0.2
                    } else {
                        1.0
                    },
                    2,
                );
                if let Who::Mob(id) = partner {
                    cx.events.push(MobEvent::LockGaze {
                        mob: id,
                        partner: cx.base.id.get(),
                    });
                }
                if let Some(t) = cx.w.target_info(partner)
                    && m.distance_sqr(cx.base, t.position) < 9.0
                    && now >= *spawn_at
                {
                    // spawnChildFromBreeding: spawn the egg/baby and rest both parents.
                    // When baby_entity_spawn has listeners on a live-baby route, defer the
                    // initiating parent's cooldown until Game::breed so an uncanceled empty
                    // slot does not leave the parent cooled down.
                    let Who::Mob(id) = partner else { return };
                    let listened_birth = cx.w.asks_live_birth(m.species());
                    if !listened_birth {
                        m.extra.in_love = 0;
                        super::finalize::set_age(m, cx.base, cx.synced, 6000, Some(cx.w));
                    }
                    cx.events.push(MobEvent::Breed {
                        parent: cx.base.id.get(),
                        partner: id,
                        equine: None,
                        parent_variant: None,
                        wolf_voice: None,
                        experience: super::BreedExperience::Deferred,
                    });
                    if brain_mut(m).kind == Kind::Sniffer {
                        // Sniffer.spawnChildFromBreeding: the experience
                        // (finalizeSpawnChildFromBreeding), then the plop,
                        // both from the parent's random; the game lays the
                        // egg. Vanilla makes the draw inside the `mob_drops`
                        // check, so it is skipped with the rule off.
                        let p = cx.base.position();
                        let at = [p.x, p.y, p.z];
                        if let Some(amount) = super::breeding_experience(m, cx.w.mob_drops) {
                            cx.events.push(MobEvent::Experience { at, amount });
                        }
                        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 0.5;
                        cx.events
                            .push(MobEvent::Sound("block.sniffer_egg.plop", at, 1.0, pitch));
                    }
                    // AnimalMakeLove clears both memories after the breeding action returns.
                    if !listened_birth {
                        mem(m).breed_target.clear();
                    }
                }
            }
            B::FollowTemptation {
                look_in_the_eyes, ..
            } => {
                let mm = mem(m);
                let still = mm.tempting_player.present()
                    && !mm.breed_target.present()
                    && !mm.is_panicking.present();
                if !still {
                    self.do_stop(m, cx);
                    return;
                }
                let eyes = *look_in_the_eyes;
                let player = mm.tempting_player.value().unwrap();
                mm.look_target.set(Tracker::entity(player, true));
                let close = follow_temptation_close(m);
                let near =
                    cx.w.target_info(player)
                        .is_some_and(|t| m.distance_sqr(cx.base, t.position) < close * close);
                let speed = if m.species() == Species::Axolotl {
                    axolotl_speed(m, cx.base, false)
                } else {
                    1.25
                };
                let mm = mem(m);
                if near {
                    mm.walk_target.clear();
                } else {
                    mm.walk_target.set(WalkTarget {
                        target: Tracker::Entity {
                            who: player,
                            eye: eyes,
                            block_eye: eyes,
                        },
                        speed,
                        close: 2,
                    });
                }
            }
            B::LookAtTargetSink(t) => {
                let visible = match mem(m).look_target.value() {
                    Some(look) => tracker_visible(m, cx.base, cx.w, look),
                    None => false,
                };
                if t.timed_out(now) || !visible {
                    self.do_stop(m, cx);
                } else if let Some(at) = mem(m).look_target.value().and_then(|l| l.position(cx.w)) {
                    m.look_at(at);
                }
            }
            B::FeelingHappy(t) | B::Scenting(t) | B::DoNothing(t) => {
                if t.timed_out(now) {
                    self.do_stop(m, cx);
                }
            }
            B::Digging(t) => {
                let ok = mem(m).sniffer_digging.present()
                    && can_dig(m, cx.base, cx.synced.read(), cx.w)
                    && m.extra.in_love <= 0;
                if t.timed_out(now) || !ok {
                    self.do_stop(m, cx);
                }
            }
            B::FinishedDigging(t) => {
                if t.timed_out(now) || !mem(m).sniffer_digging.present() {
                    self.do_stop(m, cx);
                }
            }
            B::Searching(t) => {
                let still = if !can_sniff(m, cx.base) {
                    transition(m, cx, sniffer::IDLING);
                    false
                } else {
                    let w = cx.w;
                    let mm = mem(m);
                    match (
                        mm.walk_target.value().and_then(|t| t.target.block(w)),
                        mm.sniffer_sniffing_target.value(),
                    ) {
                        (Some(a), Some(b)) => a == b,
                        _ => false,
                    }
                };
                if t.timed_out(now) || !still {
                    self.do_stop(m, cx);
                }
            }
            B::Sniffing(t) => {
                if t.timed_out(now) || !can_sniff(m, cx.base) {
                    self.do_stop(m, cx);
                }
            }
            B::WalkToLookTarget { .. }
            | B::LookAtPlayer(_)
            | B::LookAtPlayerSometimes(..)
            | B::InteractWithDoor { .. }
            | B::Stroll { .. }
            | B::FollowAdult { .. } => {}
        }
    }

    /// `BehaviorControl.doStop`.
    fn do_stop(&mut self, m: &mut Mob, cx: &mut Bx) {
        if self.one_shot() {
            self.set_one_shot(false);
            return;
        }
        let now = cx.now;
        match self {
            B::AxolotlAction { .. } => {}
            B::PlayDead(t) => t.running = false,
            B::Gate(g) => g.do_stop(m, cx),
            B::Mod(e) => e.do_stop(m, cx.base, cx.synced.read(), cx.w),
            B::Swim(t) | B::DoNothing(t) => t.running = false,
            B::AnimalPanic { t, .. } => {
                t.running = false;
                mem(m).is_panicking.clear();
            }
            B::MoveToTargetSink {
                t, cooldown, path, ..
            } => {
                t.running = false;
                if let Some(walk) = mem(m).walk_target.value()
                    && !reached(cx.base, cx.w, &walk)
                    && m.ai.nav.stuck
                    && let Ok(random) = cx.level.random()
                {
                    *cooldown = random.next_int_bound(40).unwrap_or(0);
                }
                m.nav_stop();
                let mm = mem(m);
                mm.walk_target.clear();
                mm.path.clear();
                *path = None;
            }
            B::CountDownTemptation(t) => {
                t.running = false;
                mem(m).temptation_cooldown_ticks.clear();
            }
            B::CountDownGaze(t) => {
                t.running = false;
                mem(m).gaze_cooldown_ticks.clear();
            }
            B::CountDownTransport(t) => {
                t.running = false;
                mem(m).transport_items_cooldown_ticks.clear();
            }
            B::Transport(x) => x.do_stop(m, cx),
            B::MakeLove { t, spawn_at } => {
                t.running = false;
                let mm = mem(m);
                mm.breed_target.clear();
                mm.walk_target.clear();
                mm.look_target.clear();
                *spawn_at = 0;
            }
            B::FollowTemptation { t, .. } => {
                t.running = false;
                let mm = mem(m);
                mm.temptation_cooldown_ticks.set(100);
                mm.walk_target.clear();
                mm.look_target.clear();
            }
            B::LookAtTargetSink(t) => {
                t.running = false;
                mem(m).look_target.clear();
            }
            B::FeelingHappy(t) => {
                t.running = false;
                transition(m, cx, sniffer::IDLING);
                mem(m).sniffer_happy.clear();
            }
            B::Digging(t) => {
                t.running = false;
                if t.timed_out(now) {
                    mem(m).sniff_cooldown.set_ttl((), 9600);
                } else {
                    reset_sniffing(m, cx);
                }
            }
            B::FinishedDigging(t) => {
                t.running = false;
                let finished = t.timed_out(now);
                transition(m, cx, sniffer::IDLING);
                if finished {
                    // onDiggingComplete: storeExploredPosition(getOnPos()).
                    let p = sniffer::on_pos(m, cx.base);
                    m.extra.positions.truncate(EXPLORED_MAX);
                    m.extra.positions.insert(0, p);
                }
                let mm = mem(m);
                mm.sniffer_digging.clear();
                mm.sniffer_happy.set(true);
            }
            B::Searching(t) => {
                t.running = false;
                if can_dig(m, cx.base, cx.synced.read(), cx.w) && can_sniff(m, cx.base) {
                    mem(m).sniffer_digging.set(true);
                }
                let mm = mem(m);
                mm.walk_target.clear();
                mm.sniffer_sniffing_target.clear();
            }
            B::Scenting(t) => {
                t.running = false;
                transition(m, cx, sniffer::IDLING);
            }
            B::Sniffing(t) => {
                t.running = false;
                let finished = t.timed_out(now);
                transition(m, cx, sniffer::IDLING);
                if finished && let Some(p) = dig_position(m, cx.base, cx.synced.read(), cx.w) {
                    let mm = mem(m);
                    mm.sniffer_sniffing_target.set(p);
                    mm.walk_target.set(WalkTarget {
                        target: Tracker::Block(p),
                        speed: 1.25,
                        close: 0,
                    });
                }
            }
            B::WalkToLookTarget { .. }
            | B::LookAtPlayer(_)
            | B::LookAtPlayerSometimes(..)
            | B::InteractWithDoor { .. }
            | B::Stroll { .. }
            | B::FollowAdult { .. } => {}
        }
    }
}

fn same_path(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.nodes == b.nodes && a.target == b.target,
        _ => false,
    }
}
fn dist_sqr(a: [i32; 3], b: [i32; 3]) -> i64 {
    let d = |i: usize| i64::from(a[i] - b[i]);
    d(0) * d(0) + d(1) * d(1) + d(2) * d(2)
}
fn manhattan(a: [i32; 3], b: [i32; 3]) -> i32 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
}
/// `Swim`: deeper than the jump threshold, or in lava.
fn swim_condition(m: &Mob, base: &EntityBase) -> bool {
    m.floats(base)
}
/// `PositionTracker.isVisibleBy`.
fn tracker_visible(m: &mut Mob, base: &EntityBase, w: &MobWorld, t: Tracker) -> bool {
    match t {
        Tracker::Entity { who, .. } => {
            w.target_info(who).is_some_and(|i| i.alive) && visible_contains(m, base, w, who)
        }
        Tracker::Block(_) => true,
    }
}
/// `MoveToTargetSink.reachedTarget`.
fn reached(base: &EntityBase, w: &MobWorld, walk: &WalkTarget) -> bool {
    walk.target
        .block(w)
        .is_some_and(|p| manhattan(p, block_of(base.position())) <= walk.close)
}
/// `MoveToTargetSink.tryComputePath`.
fn compute_path(
    m: &mut Mob,
    cx: &mut Bx,
    walk: &WalkTarget,
    path: &mut Option<Path>,
    speed: &mut f32,
) -> bool {
    let Some(target) = walk.target.block(cx.w) else {
        return false;
    };
    *path = m.create_path_to(cx.base, cx.synced.read(), cx.w, target, 0);
    *speed = walk.speed;
    if reached(cx.base, cx.w, walk) {
        mem(m).cant_reach_walk_target_since.clear();
    } else {
        let can_reach = path.as_ref().is_some_and(|p| p.reached);
        let mm = mem(m);
        if can_reach {
            mm.cant_reach_walk_target_since.clear();
        } else if !mm.cant_reach_walk_target_since.present() {
            mm.cant_reach_walk_target_since.set(cx.now);
        }
        if path.is_some() {
            return true;
        }
        let to = [
            f64::from(target[0]) + 0.5,
            f64::from(target[1]),
            f64::from(target[2]) + 0.5,
        ];
        if let Some(step) = m.default_random_pos_towards(
            cx.base,
            cx.w,
            10,
            7,
            to,
            f64::from(std::f32::consts::FRAC_PI_2),
        ) {
            let p = [
                step[0].floor() as i32,
                step[1].floor() as i32,
                step[2].floor() as i32,
            ];
            *path = m.create_path_to(cx.base, cx.synced.read(), cx.w, p, 0);
            return path.is_some();
        }
    }
    false
}
/// `AnimalPanic.getPanicPos`: on land 5 blocks out and 4 up or down, or
/// for a flyer the air and water around it ahead (water first when burning
/// is not reproduced: no fire reaches these scenarios).
fn panic_pos(m: &mut Mob, base: &EntityBase, w: &MobWorld, fly: bool) -> Option<[f64; 3]> {
    if fly {
        let view = m.view_vector(m.server_old());
        m.air_and_water_random_pos(base, w, 5, 4, 0, view[0], view[2])
    } else {
        m.land_random_pos(base, w, 5, 4)
    }
}
/// `BehaviorUtils.lockGazeAndWalkToEachOther` (this mob's half; the
/// partner's comes with the breed-target event).
fn lock_gaze_and_walk(m: &mut Mob, partner: Who, speed: f32, close: i32) {
    let t = Tracker::entity(partner, true);
    let mm = mem(m);
    mm.look_target.set(t);
    mm.walk_target.set(WalkTarget {
        target: t,
        speed,
        close,
    });
}
/// `FollowTemptation`'s close-enough distance.
fn follow_temptation_close(m: &mut Mob) -> f64 {
    match brain_mut(m).kind {
        Kind::Sniffer => {
            if m.is_baby() {
                2.5
            } else {
                3.5
            }
        }
        // `new FollowTemptation(speed)`: the default close-enough distance, 2.5.
        Kind::Axolotl | Kind::Tadpole => 2.5,
        Kind::Ghastling | Kind::CopperGolem => 3.0,
    }
}
fn can_mate_with(m: &Mob, w: &MobWorld, partner: Who) -> bool {
    let Who::Mob(id) = partner else { return false };
    let Some(s) = w.seen(id) else { return false };
    s.species == m.species()
        && s.in_love
        && m.extra.in_love > 0
        && (m.species() != Species::Sniffer
            || sniffer::can_mate_state(sniffer::state(m)) && sniffer::can_mate_state(s.variant))
}
fn partner_panicking(_w: &MobWorld, _partner: Who) -> bool {
    false
}
/// `AnimalMakeLove.findValidBreedPartner`.
fn breed_partner(m: &mut Mob, base: &EntityBase, w: &MobWorld) -> Option<Who> {
    find_closest(m, base, w, |m, who| can_mate_with(m, w, who))
}

// ---- The sniffer --------------------------------------------------------

/// `Sniffer.transitionTo`: the state and its sound (`this.playSound`, muted by silence).
pub(crate) fn transition(m: &mut Mob, cx: &mut Bx, to: u8) {
    let p = cx.base.position();
    let (at, silent) = ([p.x, p.y, p.z], cx.synced.silent());
    let sound = |n: &'static str, p: f32| (!silent).then_some(MobEvent::Sound(n, at, 1.0, p));
    match to {
        sniffer::FEELING_HAPPY => cx.events.extend(sound("entity.sniffer.happy", 1.0)),
        sniffer::SCENTING => {
            let pitch = if m.is_baby() { 1.3 } else { 1.0 };
            cx.events.extend(sound("entity.sniffer.scenting", pitch));
        }
        sniffer::SNIFFING => cx.events.extend(sound("entity.sniffer.sniffing", 1.0)),
        // onDiggingStart: the seed drops 120 ticks in.
        sniffer::DIGGING => m.extra.ints[3] = cx.base.tick_count as i32 + 120,
        sniffer::RISING => cx.events.extend(sound("entity.sniffer.digging_stop", 1.0)),
        _ => {}
    }
    sniffer::set_state(m, to);
}
/// `SnifferAi.resetSniffing`.
fn reset_sniffing(m: &mut Mob, cx: &mut Bx) {
    let mm = mem(m);
    mm.sniffer_digging.clear();
    mm.sniffer_sniffing_target.clear();
    transition(m, cx, sniffer::IDLING);
}
/// `Sniffer.canSniff`.
fn can_sniff(m: &Mob, base: &EntityBase) -> bool {
    !is_tempted(m)
        && !is_panicking(m)
        && !base.flags.contains(BaseFlags::IN_WATER)
        && m.extra.in_love <= 0
        && base.flags.contains(BaseFlags::ON_GROUND)
        && !m.extra.passenger
        && m.extra.leash.is_none()
}
/// `Sniffer.canDig(BlockPos)`: diggable, unexplored and reachable.
fn can_dig_at(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    p: [i32; 3],
) -> bool {
    w.has_tag(
        "minecraft:sniffer_diggable_block",
        w.block_name(p[0], p[1], p[2]),
    ) && !m.extra.positions.contains(&p)
        && m.create_path_to(base, synced, w, p, 1)
            .is_some_and(|path| path.reached)
}
/// `Sniffer.canDig()`.
fn can_dig(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) -> bool {
    if is_panicking(m)
        || is_tempted(m)
        || m.is_baby()
        || base.flags.contains(BaseFlags::IN_WATER)
        || !base.flags.contains(BaseFlags::ON_GROUND)
        || m.extra.passenger
    {
        return false;
    }
    let head = sniffer::head_block(m, base);
    can_dig_at(m, base, synced, w, [head[0], head[1] - 1, head[2]])
}
/// `Sniffer.calculateDigPosition`: the first of five ever wider land
/// positions whose block below can be dug.
fn dig_position(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) -> Option<[i32; 3]> {
    for idx in 0..5 {
        let Some(p) = m.land_random_pos(base, w, 10 + 2 * idx, 3) else {
            continue;
        };
        let below = [
            p[0].floor() as i32,
            p[1].floor() as i32 - 1,
            p[2].floor() as i32,
        ];
        if can_dig_at(m, base, synced, w, below) {
            return Some(below);
        }
    }
    None
}

/// `SnifferAi.getActivities`, in `availableBehaviorsByPriority` order: by
/// priority (`ActivityData.create(CORE, 0, ...)` numbers the core
/// behaviours 0, 1, 2...), then by the activity's bucket in the 16-bucket
/// `HashMap<Activity, ...>` (core 1, dig 3, idle 5, sniff 6, panic 15),
/// then in insertion order.
fn sniffer_package(seed: i64) -> Vec<Entry> {
    let e = |prio: i32, act: Act, b: B| Entry { prio, act, b };
    let mut l = vec![
        // Priority 0: core, dig, idle, sniff.
        e(0, Act::Core, B::Swim(Timed::new(60, 60))),
        e(0, Act::Dig, B::Digging(Timed::new(160, 180))),
        e(0, Act::Dig, B::FinishedDigging(Timed::new(40, 40))),
        e(
            0,
            Act::Idle,
            B::MakeLove {
                t: Timed::new(110, 110),
                spawn_at: 0,
            },
        ),
        e(0, Act::Sniff, B::Searching(Timed::new(600, 600))),
        // Priority 1.
        e(
            1,
            Act::Core,
            B::AnimalPanic {
                t: Timed::new(100, 120),
                fly: false,
                speed: 2.0,
            },
        ),
        e(
            1,
            Act::Idle,
            B::FollowTemptation {
                t: Timed::new(60, 60),
                look_in_the_eyes: false,
            },
        ),
        // Priority 2.
        e(2, Act::Core, move_to_target_sink(500, 700)),
        e(2, Act::Idle, B::LookAtTargetSink(Timed::new(45, 90))),
        // Priority 3.
        e(3, Act::Core, B::CountDownTemptation(Timed::new(60, 60))),
        e(3, Act::Idle, B::FeelingHappy(Timed::new(40, 100))),
    ];
    // Priority 4.
    l.push(e(
        4,
        Act::Idle,
        B::Gate(Box::new(Gate::run_one(
            seed,
            vec![
                (
                    B::WalkToLookTarget {
                        running: false,
                        speed: 1.0,
                        close: 3,
                    },
                    2,
                ),
                (B::Scenting(Timed::new(40, 80)), 1),
                (B::Sniffing(Timed::new(40, 80)), 1),
                (B::LookAtPlayer(false), 1),
                (
                    B::Stroll {
                        running: false,
                        fly: false,
                        speed: 1.0,
                        range: (10, 7),
                    },
                    1,
                ),
                (B::DoNothing(Timed::new(5, 20)), 2),
            ],
        ))),
    ));
    l
}
/// `HappyGhastAi.getActivities`, in `availableBehaviorsByPriority` order.
/// `CopperGolemAi.getActivities`, in tick order: the core behaviours take
/// priorities 0 to 5 in turn (`ActivityData.create(CORE, 0, ..)`), the idle
/// ones 0, 1 and 2.
fn copper_golem_package(seed: i64) -> Vec<Entry> {
    let e = |prio: i32, act: Act, b: B| Entry { prio, act, b };
    vec![
        // Priority 0.
        e(
            0,
            Act::Core,
            B::AnimalPanic {
                t: Timed::new(100, 120),
                fly: false,
                speed: 1.5,
            },
        ),
        e(0, Act::Idle, B::Transport(Box::default())),
        // Priority 1.
        e(1, Act::Core, B::LookAtTargetSink(Timed::new(45, 90))),
        e(1, Act::Idle, B::LookAtPlayerSometimes(false, 0)),
        // Priority 2: RunOne(stroll or do nothing) while there is no walk
        // target and the transport cools down.
        e(2, Act::Core, move_to_target_sink(150, 250)),
        e(
            2,
            Act::Idle,
            B::Gate(Box::new(
                Gate::run_one(
                    seed,
                    vec![
                        (
                            B::Stroll {
                                running: false,
                                fly: false,
                                speed: 1.0,
                                range: (2, 2),
                            },
                            1,
                        ),
                        (B::DoNothing(Timed::new(30, 60)), 1),
                    ],
                )
                .when(|mm| {
                    !mm.walk_target.present() && mm.transport_items_cooldown_ticks.present()
                }),
            )),
        ),
        // Priority 3.
        e(
            3,
            Act::Core,
            B::InteractWithDoor {
                running: false,
                last_node: None,
                cooldown: 0,
            },
        ),
        // Priorities 4 and 5.
        e(4, Act::Core, B::CountDownGaze(Timed::new(60, 60))),
        e(5, Act::Core, B::CountDownTransport(Timed::new(60, 60))),
    ]
}

fn ghastling_package(seed: i64) -> Vec<Entry> {
    let e = |prio: i32, act: Act, b: B| Entry { prio, act, b };
    vec![
        // Priority 0.
        e(0, Act::Core, B::Swim(Timed::new(60, 60))),
        // Priority 1.
        e(
            1,
            Act::Core,
            B::AnimalPanic {
                t: Timed::new(100, 120),
                fly: true,
                speed: 2.0,
            },
        ),
        e(
            1,
            Act::Idle,
            B::FollowTemptation {
                t: Timed::new(60, 60),
                look_in_the_eyes: true,
            },
        ),
        // Priority 2.
        e(2, Act::Core, B::LookAtTargetSink(Timed::new(45, 90))),
        e(
            2,
            Act::Idle,
            B::FollowAdult {
                running: false,
                player: true,
            },
        ),
        // Priority 3.
        e(3, Act::Core, move_to_target_sink(150, 250)),
        e(
            3,
            Act::Idle,
            B::FollowAdult {
                running: false,
                player: false,
            },
        ),
        // Priority 4.
        e(4, Act::Core, B::CountDownTemptation(Timed::new(60, 60))),
        e(
            4,
            Act::Idle,
            B::Gate(Box::new(Gate::run_one(
                seed,
                vec![
                    (
                        B::Stroll {
                            running: false,
                            fly: true,
                            speed: 1.0,
                            range: (10, 7),
                        },
                        1,
                    ),
                    (
                        B::WalkToLookTarget {
                            running: false,
                            speed: 1.0,
                            close: 3,
                        },
                        1,
                    ),
                ],
            ))),
        ),
    ]
}
fn move_to_target_sink(min: i32, max: i32) -> B {
    B::MoveToTargetSink {
        t: Timed::new(min, max),
        cooldown: 0,
        path: None,
        last_target: None,
        speed: 0.0,
    }
}

// ---- AxolotlAi -----------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum AxolotlAction {
    ValidateDead,
    StartAttack,
    StopAttack,
    Chase,
    Bite,
    EraseAttackBreeding,
    EraseDeadBreeding,
    FindLiquid,
    SwimStroll,
    WalkFromLook,
    /// `SetWalkTargetFromLookTarget.create(0.5, 3)` of the tadpole: no condition on the
    /// water, a fixed speed.
    TadpoleWalkFromLook,
    StayWater,
    StayGround,
}
fn axolotl_speed(_m: &Mob, base: &EntityBase, chase: bool) -> f32 {
    if base.flags.contains(BaseFlags::IN_WATER) {
        if chase { 0.6 } else { 0.5 }
    } else {
        0.15
    }
}
pub fn set_play_dead(m: &mut Mob, base: &EntityBase) {
    if m.extra.animal_brain.is_none() {
        init(m, i64::from(base.id.get()));
    }
    mem(m).play_dead_ticks.set(super::axolotl::PLAY_DEAD_TICKS);
}
pub fn hunting_cooldown(m: &Mob) -> Option<i64> {
    mem_ref(m).and_then(|mm| {
        mm.hunting_cooldown
            .get()
            .and_then(|_| (mm.hunting_cooldown.ttl > 0).then_some(mm.hunting_cooldown.ttl))
    })
}
pub fn set_hunting_cooldown(m: &mut Mob, base: &EntityBase, ticks: i64) {
    if m.extra.animal_brain.is_none() {
        init(m, i64::from(base.id.get()));
    }
    if ticks > 0 {
        mem(m).hunting_cooldown.set_ttl(true, ticks);
    } else {
        mem(m).hunting_cooldown.clear();
    }
}
fn validate_play_dead(b: &mut Brain) -> bool {
    let Some(ticks) = b.mem.play_dead_ticks.value() else {
        return false;
    };
    if ticks <= 0 {
        b.mem.play_dead_ticks.clear();
        b.mem.hurt_by_entity.clear();
        b.activity = Act::Idle;
    } else {
        b.mem.play_dead_ticks.set(ticks - 1);
    }
    true
}
fn update_axolotl_activity(b: &mut Brain) {
    let old = b.activity;
    // PLAY_DEAD remains active until ValidatePlayDead resets to default IDLE.
    if old == Act::PlayDead {
        return;
    }
    b.activity = if b.mem.play_dead_ticks.present() {
        Act::PlayDead
    } else if b.mem.attack_target.present() {
        Act::Fight
    } else {
        Act::Idle
    };
    if old != b.activity && old == Act::Fight {
        b.mem
            .hunting_cooldown
            .set_ttl(true, super::axolotl::HUNTING_COOLDOWN);
        b.mem.attack_target.clear();
    }
}
fn sense_axolotl_attackables(m: &mut Mob, base: &EntityBase, w: &MobWorld) {
    let cooldown = mem(m).hunting_cooldown.present();
    let target = find_closest(m, base, w, |m, who| {
        let Who::Mob(id) = who else { return false };
        let Some(s) = w.seen(id) else { return false };
        super::axolotl::prey_eligible(
            m.distance_sqr(base, s.position),
            s.in_water,
            w.entity_tag_bit(
                &s.kind,
                crate::items::EntityTypeTags::AXOLOTL_ALWAYS_HOSTILES,
            ),
            w.entity_tag_bit(&s.kind, crate::items::EntityTypeTags::AXOLOTL_HUNT_TARGETS),
            cooldown,
            s.alive && !s.playing_dead,
        )
    });
    mem(m).nearest_attackable.set_opt(target);
}
fn axolotl_action(m: &mut Mob, cx: &mut Bx, action: AxolotlAction, until: &mut i64) -> bool {
    use AxolotlAction::*;
    match action {
        ValidateDead => validate_play_dead(brain_mut(m)),
        StartAttack => {
            let mm = mem(m);
            if mm.attack_target.present() || mm.breed_target.present() {
                return false;
            }
            let Some(target) = mm.nearest_attackable.value() else {
                return false;
            };
            if !cx
                .w
                .target_info(target)
                .is_some_and(|t| t.alive && !t.creative)
            {
                return false;
            }
            let super::TargetChange::Set(Some(target)) =
                cx.w.change_target(m, cx.base, cx.synced.read(), true, Some(target))
            else {
                return false;
            };
            mem(m).attack_target.set(target);
            mem(m).cant_reach_walk_target_since.clear();
            m.ai.target = Some(target);
            true
        }
        StopAttack => {
            let Some(target) = mem(m).attack_target.value() else {
                return false;
            };
            let tired = mem(m)
                .cant_reach_walk_target_since
                .value()
                .is_some_and(|t| cx.now - t > 200);
            let valid =
                cx.w.target_info(target)
                    .is_some_and(|t| t.alive && !t.creative)
                    && match target {
                        Who::Mob(id) => cx.w.seen(id).is_some_and(|s| !s.playing_dead),
                        Who::Player => true,
                    };
            if (tired || !valid)
                && let super::TargetChange::Set(next) =
                    cx.w.change_target(m, cx.base, cx.synced.read(), true, None)
            {
                if next != Some(target) {
                    super::axolotl::on_stop_attacking(m, cx.base, cx.w, target, cx.events);
                }
                mem(m).attack_target.set_opt(next);
                m.ai.target = next;
            }
            true
        }
        Chase => {
            let Some(target) = mem(m).attack_target.value() else {
                return false;
            };
            let speed = axolotl_speed(m, cx.base, true);
            if cx
                .w
                .target_info(target)
                .is_some_and(|t| m.within_melee_range(cx.base, cx.synced.read(), cx.w, &t))
                && visible_contains(m, cx.base, cx.w, target)
            {
                mem(m).walk_target.clear();
            } else {
                let tracker = Tracker::entity(target, true);
                mem(m).look_target.set(tracker);
                mem(m).walk_target.set(WalkTarget {
                    target: Tracker::entity(target, false),
                    speed,
                    close: 0,
                });
            }
            true
        }
        Bite => {
            let mm = mem(m);
            if mm.attack_cooling_down.present() {
                return false;
            }
            let Some(target) = mm.attack_target.value() else {
                return false;
            };
            if !visible_contains(m, cx.base, cx.w, target)
                || !cx
                    .w
                    .target_info(target)
                    .is_some_and(|t| m.within_melee_range(cx.base, cx.synced.read(), cx.w, &t))
            {
                return false;
            }
            mem(m).look_target.set(Tracker::entity(target, true));
            m.swing();
            super::ai::do_hurt_target(
                m,
                target,
                &mut super::goals::Cx {
                    base: &mut *cx.base,
                    synced: &mut *cx.synced,
                    w: cx.w,
                    level: cx.level,
                    events: cx.events,
                },
            );
            mem(m).attack_cooling_down.set_ttl(true, 20);
            true
        }
        EraseAttackBreeding | EraseDeadBreeding => {
            if !mem(m).breed_target.present() {
                return false;
            }
            if matches!(action, EraseAttackBreeding) {
                if let super::TargetChange::Set(next) =
                    cx.w.change_target(m, cx.base, cx.synced.read(), true, None)
                {
                    mem(m).attack_target.set_opt(next);
                    m.ai.target = next;
                }
            } else {
                mem(m).play_dead_ticks.clear();
            }
            true
        }
        FindLiquid => {
            if mem(m).walk_target.present() || mem(m).attack_target.present() {
                return false;
            }
            let at = cx.base.position();
            let p = [
                at.x.floor() as i32,
                at.y.floor() as i32,
                at.z.floor() as i32,
            ];
            if cx.w.fluid(p[0], p[1], p[2]) == crate::blocks::Fluid::Water {
                return false;
            }
            if cx.now < *until {
                *until = cx.now + 22;
                return true;
            }
            let mut positions = Vec::new();
            // BlockPos.withinManhattan: distance, x, y, then positive/negative z.
            for distance in 0..=18i32 {
                for x in -6..=6i32 {
                    for y in -6..=6i32 {
                        let z = distance - x.abs() - y.abs();
                        if !(0..=6).contains(&z) {
                            continue;
                        }
                        positions.push([p[0] + x, p[1] + y, p[2] + z]);
                        if z != 0 {
                            positions.push([p[0] + x, p[1] + y, p[2] - z]);
                        }
                    }
                }
            }
            let mut found = None;
            for q in positions {
                if (q[0] == p[0] && q[2] == p[2])
                    || cx.w.fluid(q[0], q[1], q[2]) != crate::blocks::Fluid::Water
                {
                    continue;
                }
                let name = cx.w.block_name(q[0], q[1], q[2]);
                if name != "minecraft:water" {
                    continue;
                }
                if cx.w.block_name(q[0], q[1] + 1, q[2]).ends_with("air") {
                    found = Some(q);
                    break;
                }
                let v = Vec3::new(
                    f64::from(q[0]) + 0.5,
                    f64::from(q[1]) + 0.5,
                    f64::from(q[2]) + 0.5,
                );
                if found.is_none() && m.distance_sqr(cx.base, v) >= 2.25 {
                    found = Some(q);
                }
            }
            if let Some(q) = found {
                mem(m).look_target.set(Tracker::Block(q));
                mem(m).walk_target.set(WalkTarget {
                    target: Tracker::Block(q),
                    speed: 0.15,
                    close: 0,
                });
            }
            *until = cx.now + 40;
            true
        }
        SwimStroll => {
            if mem(m).walk_target.present() || !cx.base.flags.contains(BaseFlags::IN_WATER) {
                return false;
            }
            let mut fallback: Option<Vec3> = None;
            for (h, v) in [(1, 1), (3, 3), (5, 5), (6, 5), (7, 7), (10, 7)] {
                let at = cx.base.position();
                let point = if let Some(p) = fallback {
                    let delta = Vec3::new(p.x - at.x, p.y - at.y, p.z - at.z);
                    let length = (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
                    let n = if length < 1.0e-5 {
                        Vec3::ZERO
                    } else {
                        Vec3::new(delta.x / length, delta.y / length, delta.z / length)
                    };
                    Some(Vec3::new(
                        at.x + n.x * f64::from(h),
                        at.y + n.y * f64::from(v),
                        at.z + n.z * f64::from(h),
                    ))
                } else {
                    let mut p = m.default_random_pos(cx.base, cx.w, h, v);
                    let mut count = 0;
                    while let Some(q) = p {
                        let state = cx.w.world.block(
                            q[0].floor() as i32,
                            q[1].floor() as i32,
                            q[2].floor() as i32,
                        );
                        if cx
                            .w
                            .data
                            .pathfindable(state, super::data::PathComputationType::Water)
                            || count >= 10
                        {
                            break;
                        }
                        count += 1;
                        p = m.default_random_pos(cx.base, cx.w, h, v);
                    }
                    p.map(|q| Vec3::new(q[0], q[1], q[2]))
                };
                let Some(point) = point else { break };
                let q = [
                    point.x.floor() as i32,
                    point.y.floor() as i32,
                    point.z.floor() as i32,
                ];
                let restricted = m.restricted(cx.base, f64::from(h), q);
                if cx.w.fluid(q[0], q[1], q[2]) == crate::blocks::Fluid::None || restricted {
                    break;
                }
                fallback = Some(point);
            }
            mem(m)
                .walk_target
                .set_opt(fallback.map(|p| WalkTarget::point([p.x, p.y, p.z], 0.5, 0)));
            true
        }
        WalkFromLook => {
            if mem(m).walk_target.present() {
                return false;
            }
            let Some(t) = mem(m).look_target.value() else {
                return false;
            };
            let Some(p) = t.block(cx.w) else { return false };
            if (cx.w.fluid(p[0], p[1], p[2]) == crate::blocks::Fluid::Water)
                != cx.base.flags.contains(BaseFlags::IN_WATER)
            {
                return false;
            }
            let speed = axolotl_speed(m, cx.base, false);
            mem(m).walk_target.set(WalkTarget {
                target: t,
                speed,
                close: 3,
            });
            true
        }
        TadpoleWalkFromLook => {
            if mem(m).walk_target.present() {
                return false;
            }
            let Some(t) = mem(m).look_target.value() else {
                return false;
            };
            mem(m).walk_target.set(WalkTarget {
                target: t,
                speed: 0.5,
                close: 3,
            });
            true
        }
        StayWater => cx.base.flags.contains(BaseFlags::IN_WATER),
        StayGround => cx.base.flags.contains(BaseFlags::ON_GROUND),
    }
}
/// `TadpoleAi`: the core activity (panic 2.0, the look and move sinks, the temptation
/// cooldown) and the idle one (look at a player now and then, follow frog food at 1.25,
/// then swim about, walk to what it looks at, or stay put in water).
fn tadpole_package(seed: i64) -> Vec<Entry> {
    use Act::*;
    use AxolotlAction::*;
    let e = |prio: i32, act, b| Entry { prio, act, b };
    let action = |action| B::AxolotlAction {
        action,
        running: false,
        until: 0,
    };
    vec![
        // Priority 0.
        e(
            0,
            Core,
            B::AnimalPanic {
                t: Timed::new(100, 120),
                fly: false,
                speed: 2.0,
            },
        ),
        e(0, Idle, B::LookAtPlayerSometimes(false, 0)),
        // Priority 1.
        e(1, Core, B::LookAtTargetSink(Timed::new(45, 90))),
        e(
            1,
            Idle,
            B::FollowTemptation {
                t: Timed::new(60, 60),
                look_in_the_eyes: false,
            },
        ),
        // Priority 2.
        e(2, Core, move_to_target_sink(150, 250)),
        e(
            2,
            Idle,
            B::Gate(Box::new(Gate {
                running: false,
                shuffle: false,
                try_all: true,
                random: sunrise_core::random::LegacyRandom::new(seed),
                kids: vec![
                    (action(SwimStroll), 2, 0.0),
                    (action(TadpoleWalkFromLook), 3, 0.0),
                    (action(StayWater), 5, 0.0),
                ],
                when: Some(|mm| !mm.walk_target.present()),
            })),
        ),
        // Priority 3.
        e(3, Core, B::CountDownTemptation(Timed::new(60, 60))),
    ]
}

// ---- Mod behaviors ------------------------------------------------------

/// Validate that this brain keeps a slot for `activity`.
pub(super) fn validate_activity(
    activity: mod_api::Activity,
) -> Result<(), mod_api::BehaviorRefusal> {
    act_of(activity).map(|_| ())
}

/// Apply staged mod behaviors to the animal brain if it is still the same
/// `generation` instance; otherwise discard them safely and return `false`.
pub(super) fn apply_staged(
    m: &mut Mob,
    generation: u64,
    staged: Vec<mod_api::RegisteredBehavior>,
) -> bool {
    let Some(b) = m.extra.animal_brain.as_deref_mut() else {
        super::mod_behaviors::discard_registrations(staged);
        return false;
    };
    if b.generation != generation {
        super::mod_behaviors::discard_registrations(staged);
        return false;
    }
    let before = b.list.len();
    for r in staged {
        let act = act_of(r.activity).expect("staged activity was validated on add");
        b.list.push(Entry {
            prio: r.priority,
            act,
            b: B::Mod(super::mod_behaviors::ModBehavior::new(r)),
        });
    }
    if b.list.len() > before {
        b.list.sort_by_key(|e| {
            (
                e.prio,
                match e.act {
                    Act::Core => 1,
                    Act::Dig => 3,
                    Act::Idle => 5,
                    Act::Sniff => 6,
                    Act::Fight => 14,
                    Act::PlayDead => 15,
                    Act::Panic => 15,
                },
            )
        });
    }
    true
}

/// This brain's slot for a mod-api activity.
fn act_of(activity: mod_api::Activity) -> Result<Act, mod_api::BehaviorRefusal> {
    use mod_api::Activity as A;
    Ok(match activity {
        A::Core => Act::Core,
        A::Idle => Act::Idle,
        A::Fight => Act::Fight,
        A::PlayDead => Act::PlayDead,
        A::Sniff => Act::Sniff,
        A::Dig => Act::Dig,
        A::Panic => Act::Panic,
        other => return Err(mod_api::BehaviorRefusal::UnknownActivity(other)),
    })
}

/// The list's `(prio, activity, is a mod's)` keys, in `Brain.tick`'s start
/// order — the inspection the goal selector's `entries` gives goals' tests.
pub fn entry_keys(m: &Mob) -> Option<Vec<(i32, Act, bool)>> {
    brain(m).map(|b| {
        b.list
            .iter()
            .map(|e| (e.prio, e.act, matches!(e.b, B::Mod(_))))
            .collect()
    })
}

fn axolotl_package(seed: i64) -> Vec<Entry> {
    use Act::*;
    use AxolotlAction::*;
    let e = |prio: i32, act, b| Entry { prio, act, b };
    let action = |action| B::AxolotlAction {
        action,
        running: false,
        until: 0,
    };
    vec![
        // Native activity slots, merged by behavior priority.
        e(0, Core, B::LookAtTargetSink(Timed::new(45, 90))),
        e(0, Idle, B::LookAtPlayerSometimes(false, 0)),
        e(0, Fight, action(StopAttack)),
        e(0, PlayDead, B::PlayDead(Timed::new(200, 200))),
        e(1, Core, move_to_target_sink(150, 250)),
        e(
            1,
            Idle,
            B::MakeLove {
                t: Timed::new(110, 110),
                spawn_at: 0,
            },
        ),
        e(1, Fight, action(Chase)),
        e(1, PlayDead, action(EraseDeadBreeding)),
        e(2, Core, action(ValidateDead)),
        e(
            2,
            Idle,
            B::Gate(Box::new(Gate::run_one(
                seed,
                vec![
                    (
                        B::FollowTemptation {
                            t: Timed::new(60, 60),
                            look_in_the_eyes: false,
                        },
                        1,
                    ),
                    (
                        B::FollowAdult {
                            running: false,
                            player: false,
                        },
                        1,
                    ),
                ],
            ))),
        ),
        e(2, Fight, action(Bite)),
        e(3, Core, B::CountDownTemptation(Timed::new(60, 60))),
        e(3, Idle, action(StartAttack)),
        e(3, Idle, action(FindLiquid)),
        e(3, Fight, action(EraseAttackBreeding)),
        e(
            4,
            Idle,
            B::Gate(Box::new(Gate {
                running: false,
                shuffle: false,
                try_all: true,
                random: sunrise_core::random::LegacyRandom::new(seed),
                kids: vec![
                    (action(SwimStroll), 2, 0.0),
                    (
                        B::Stroll {
                            running: false,
                            fly: false,
                            speed: 0.15,
                            range: (10, 7),
                        },
                        2,
                        0.0,
                    ),
                    (action(WalkFromLook), 3, 0.0),
                    (action(StayWater), 5, 0.0),
                    (action(StayGround), 5, 0.0),
                ],
                when: Some(|mm| !mm.walk_target.present()),
            })),
        ),
    ]
}

// ---- Debug output (the mob AI harness) ------------------------------------

fn pos(p: [i32; 3]) -> String {
    format!("{},{},{}", p[0], p[1], p[2])
}
fn who(w: Who) -> String {
    match w {
        Who::Player => "player".into(),
        Who::Mob(id) => format!("e{id}"),
    }
}
fn tracker(t: Tracker) -> String {
    match t {
        Tracker::Entity { who: e, .. } => who(e),
        Tracker::Block(p) => pos(p),
    }
}

/// The active activities and the memories, as the mob AI oracle prints
/// them.
pub fn describe(m: &Mob) -> Option<(String, String)> {
    let b = brain(m)?;
    let mut acts = ["core", b.activity.name()];
    acts.sort_unstable();
    let mm = &b.mem;
    let mut out: Vec<String> = Vec::new();
    let mut put = |name: &str, value: String, ttl: i64| {
        if ttl == NEVER {
            out.push(format!("{name}={value}"));
        } else {
            out.push(format!("{name}={value}@{ttl}"));
        }
    };
    macro_rules! slot {
        ($name:expr, $s:expr, $f:expr) => {
            if let Some(v) = $s.get() {
                put($name, $f(v), $s.ttl);
            }
        };
    }
    let n = |l: &Vec<Who>| format!("n{}", l.len());
    slot!("nearest_attackable", mm.nearest_attackable, |v: &Who| who(
        *v
    ));
    slot!("attack_target", mm.attack_target, |v: &Who| who(*v));
    slot!("attack_cooling_down", mm.attack_cooling_down, |v: &bool| v
        .to_string());
    slot!("has_hunting_cooldown", mm.hunting_cooldown, |v: &bool| v
        .to_string());
    slot!("play_dead_ticks", mm.play_dead_ticks, |v: &i32| v
        .to_string());
    slot!("mobs", mm.mobs, n);
    slot!("visible_mobs", mm.visible_mobs, |_: &Visible| {
        "NearestVisibleLivingEntities".to_string()
    });
    slot!("nearest_players", mm.nearest_players, n);
    slot!(
        "nearest_visible_player",
        mm.nearest_visible_player,
        |e: &Who| who(*e)
    );
    slot!(
        "nearest_visible_targetable_player",
        mm.nearest_visible_targetable_player,
        |e: &Who| who(*e)
    );
    slot!(
        "nearest_visible_targetable_players",
        mm.nearest_visible_targetable_players,
        n
    );
    slot!(
        "nearest_visible_adult",
        mm.nearest_visible_adult,
        |e: &Who| who(*e)
    );
    slot!("walk_target", mm.walk_target, |t: &WalkTarget| format!(
        "{}/{:x}/{}",
        tracker(t.target),
        t.speed.to_bits(),
        t.close
    ));
    slot!("look_target", mm.look_target, |t: &Tracker| tracker(*t));
    slot!("breed_target", mm.breed_target, |e: &Who| who(*e));
    slot!("path", mm.path, |p: &Path| format!("path{}", pos(p.target)));
    slot!("hurt_by", mm.hurt_by, |_: &bool| "DamageSource".to_string());
    slot!("hurt_by_entity", mm.hurt_by_entity, |e: &Who| who(*e));
    slot!(
        "cant_reach_walk_target_since",
        mm.cant_reach_walk_target_since,
        |t: &i64| t.to_string()
    );
    slot!("tempting_player", mm.tempting_player, |e: &Who| who(*e));
    slot!(
        "temptation_cooldown_ticks",
        mm.temptation_cooldown_ticks,
        |t: &i32| t.to_string()
    );
    slot!("is_panicking", mm.is_panicking, |b: &bool| b.to_string());
    slot!("sniffer_digging", mm.sniffer_digging, |b: &bool| b
        .to_string());
    slot!(
        "sniffer_sniffing_target",
        mm.sniffer_sniffing_target,
        |p: &[i32; 3]| pos(*p)
    );
    slot!("sniffer_happy", mm.sniffer_happy, |b: &bool| b.to_string());
    slot!("sniff_cooldown", mm.sniff_cooldown, |_: &()| "u"
        .to_string());
    slot!("gaze_cooldown_ticks", mm.gaze_cooldown_ticks, |t: &i32| t
        .to_string());
    slot!(
        "transport_items_cooldown_ticks",
        mm.transport_items_cooldown_ticks,
        |t: &i32| t.to_string()
    );
    slot!(
        "doors_to_close",
        mm.doors_to_close,
        |l: &Vec<[i32; 3]>| format!("n{}", l.len())
    );
    slot!(
        "visited_block_positions",
        mm.visited_block_positions,
        |l: &Vec<[i32; 3]>| format!("n{}", l.len())
    );
    slot!(
        "unreachable_transport_block_positions",
        mm.unreachable_transport_block_positions,
        |l: &Vec<[i32; 3]>| format!("n{}", l.len())
    );
    if b.kind == Kind::Sniffer && !m.extra.positions.is_empty() {
        put(
            "sniffer_explored_positions",
            format!("n{}", m.extra.positions.len()),
            NEVER,
        );
    }
    out.sort();
    Some((acts.join("|"), out.join(" ")))
}

#[cfg(test)]
mod axolotl_parity_tests {
    use super::*;
    use crate::mobs::TestMob;
    fn empty_brain() -> Brain {
        Brain {
            generation: 0,
            kind: Kind::Axolotl,
            mem: Memories::default(),
            sensors: Vec::new(),
            activity: Act::Idle,
            list: Vec::new(),
        }
    }
    #[test]
    #[ignore = "daily"]
    fn axolotl_senses_content_prey_tagged_by_registry_id() {
        use crate::items::{EntityTypeTags, Items};
        use std::sync::Arc;

        let mut items = Items::empty();
        items.set_entity_type_tags(EntityTypeTags::from_ordered(
            [(
                "minecraft:axolotl_hunt_targets".into(),
                vec!["test:custom_prey".into()],
            )]
            .into(),
            vec!["test:custom_prey".into()].into(),
        ));
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "test:custom_prey".into();
        // Its place in the registry IDs above, as a content type's is set at load.
        kind.flags.entity_tag_slot = Some(0);
        kind.species = Species::Cod;
        let mut prey = TestMob::new(2, Arc::new(kind), Vec3::new(2.0, 80.0, 0.0), 0.0);
        prey.base.flags.insert(BaseFlags::IN_WATER);
        let others = [prey.seen(&crate::mobs::EmptyRides, None, &items)];
        assert!(crate::mobs::world::with_test_world(
            &others,
            |world, types| {
                let w = MobWorld {
                    items: Some(&items),
                    ..world.clone()
                };
                let mut axolotl = TestMob::new(
                    1,
                    Arc::new(types.types["minecraft:axolotl"].clone()),
                    Vec3::new(0.0, 80.0, 0.0),
                    0.0,
                );
                let prey_id = prey.base.id.get();
                let mut brain = empty_brain();
                brain.mem.visible_mobs.set(Visible {
                    list: vec![Who::Mob(prey_id)],
                    cache: vec![(Who::Mob(prey_id), true)],
                });
                axolotl.extra.animal_brain = Some(Box::new(brain));
                sense_axolotl_attackables(&mut axolotl.mob, &axolotl.base, &w);
                assert_eq!(
                    mem(&mut axolotl).nearest_attackable.value(),
                    Some(Who::Mob(prey_id))
                );
            }
        ));
    }
    #[test]
    fn fight_exit_sets_hunting_cooldown_and_play_dead_has_priority() {
        let mut b = empty_brain();
        b.mem.attack_target.set(Who::Mob(1));
        update_axolotl_activity(&mut b);
        assert_eq!(b.activity, Act::Fight);
        b.mem.play_dead_ticks.set(200);
        update_axolotl_activity(&mut b);
        assert_eq!(b.activity, Act::PlayDead);
        assert_eq!(b.mem.hunting_cooldown.ttl, 2400);
        assert!(!b.mem.attack_target.present());
        for _ in 0..2400 {
            b.mem.hunting_cooldown.tick();
        }
        assert!(b.mem.hunting_cooldown.present());
        b.mem.hunting_cooldown.tick();
        assert!(!b.mem.hunting_cooldown.present());
    }
    #[test]
    fn play_dead_flag_ends_at_zero_before_memory_is_erased() {
        let mut b = empty_brain();
        b.activity = Act::PlayDead;
        b.mem.play_dead_ticks.set(200);
        b.mem.hurt_by_entity.set(Who::Mob(7));
        for _ in 0..200 {
            assert!(validate_play_dead(&mut b));
        }
        assert_eq!(b.mem.play_dead_ticks.value(), Some(0));
        assert_eq!(b.activity, Act::PlayDead);
        assert!(validate_play_dead(&mut b));
        assert!(!b.mem.play_dead_ticks.present());
        assert!(!b.mem.hurt_by_entity.present());
        assert_eq!(b.activity, Act::Idle);
    }
    #[test]
    fn axolotl_has_native_activity_brain_not_fallback_goals() {
        assert!(kind_for_species(Species::Axolotl).is_some());
    }
}

#[cfg(test)]
mod brain_tick_count_tests {
    use super::*;
    use crate::mobs::TestMob;
    use std::sync::Arc;

    /// `Sniffer.customServerAiStep` ticks the brain once per AI step (#6470): a memory with a
    /// time to live counts down by one a tick, and so does every brain-run species', the
    /// ghastling (a baby happy ghast, whose brain runs only while it is one) included.
    #[test]
    #[ignore = "daily"]
    fn an_animal_brain_ticks_once_per_ai_step() {
        // Prepared data through the tests' one boundary, which fails (never skips) on a missing input.
        let root = crate::prepared_test_root::prepared_root(&[&[
            "entity-types.json",
            "movement-properties.nbt",
            "sunrise-resources.json",
            "facts.json",
            "block-tags.json",
        ]]);
        assert!(crate::mobs::world::with_resource_test_world(
            &root,
            &[],
            true,
            true,
            |_, _| {},
            |w, types| {
                for (kind, baby) in [
                    ("minecraft:sniffer", false),
                    ("minecraft:copper_golem", false),
                    ("minecraft:axolotl", false),
                    ("minecraft:tadpole", false),
                    ("minecraft:happy_ghast", true),
                ] {
                    let mut test_mob = TestMob::new(
                        1,
                        Arc::new(types.types[kind].clone()),
                        Vec3::new(0.5, 80.0, 0.5),
                        0.0,
                    );
                    let TestMob {
                        mob: m,
                        base,
                        synced,
                    } = &mut test_mob;
                    if baby {
                        crate::mobs::finalize::set_baby(m, base, synced, true);
                        assert!(m.is_baby(), "{kind}");
                    }
                    ensure_brain(m, base);
                    // `forgetOutdatedMemories` decrements it once per brain tick; nothing the
                    // brain runs in three ticks sets it.
                    mem(m).sniff_cooldown.set_ttl((), 100);
                    let mut fixture = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    for tick in 1..=3 {
                        assert!(
                            m.tick(base, synced, w, &mut fixture.level(), &mut events),
                            "{kind}"
                        );
                        assert_eq!(
                            mem(m).sniff_cooldown.ttl(),
                            100 - tick,
                            "{kind} tick {tick}"
                        );
                    }
                }
            }
        ));
    }
}

#[cfg(test)]
mod breeding_duration_tests {
    use super::*;
    #[test]
    fn axolotl_breeding_uses_native_110_tick_timeout() {
        let package = axolotl_package(1);
        let timed = package
            .iter()
            .find_map(|e| {
                if let B::MakeLove { t, .. } = &e.b {
                    Some(t)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!((timed.min, timed.max), (110, 110));
    }
}

/// `InteractWithDoor`: open the doors on the path, close the ones passed.
fn interact_with_doors(m: &mut Mob, cx: &mut Bx, from: PathNode, to: PathNode) {
    let (from, to) = ([from.x, from.y, from.z], [to.x, to.y, to.z]);
    // The door being left is remembered even when it is open already; the
    // one ahead only when this mob opens it.
    for (p, always) in [(from, true), (to, false)] {
        let Some(open) = door_open(cx.w, p) else {
            continue;
        };
        if !open {
            cx.events.push(MobEvent::SetDoorOpen { pos: p, open: true });
        }
        if always || !open {
            let doors = &mut mem(m).doors_to_close;
            let mut list = doors.get().cloned().unwrap_or_default();
            if !list.contains(&p) {
                list.push(p);
                doors.set(list);
            }
        }
    }
    close_doors(m, cx, from, to);
}
/// Whether the block at `p` is a door mobs open (`MOB_INTERACTABLE_DOORS`),
/// and then whether it is open.
fn door_open(w: &MobWorld, p: [i32; 3]) -> Option<bool> {
    let name = w.block_name(p[0], p[1], p[2]);
    (name.ends_with("_door") && w.has_tag("minecraft:mob_interactable_doors", name))
        .then(|| w.prop(p[0], p[1], p[2], "open") == Some("true"))
}
/// `InteractWithDoor.closeDoorsThatIHaveOpenedOrPassedThrough`: the remembered
/// doors other than the two of the step being taken are forgotten, and closed
/// when still open and within 3 blocks. (Another mob of its kind coming
/// through the door is not looked for.)
fn close_doors(m: &mut Mob, cx: &mut Bx, from: [i32; 3], to: [i32; 3]) {
    let Some(doors) = mem(m).doors_to_close.get().cloned() else {
        return;
    };
    let mut kept = Vec::new();
    for door in doors {
        if from == door || to == door {
            kept.push(door);
            continue;
        }
        let centre = Vec3::new(
            f64::from(door[0]) + 0.5,
            f64::from(door[1]) + 0.5,
            f64::from(door[2]) + 0.5,
        );
        if centre.distance_squared(cx.base.position()) >= 9.0 || door_open(cx.w, door) != Some(true)
        {
            continue;
        }
        cx.events.push(MobEvent::SetDoorOpen {
            pos: door,
            open: false,
        });
    }
    mem(m).doors_to_close.set(kept);
}
