//! The warden (`Warden`, `AngerManagement`): anger kept per entity,
//! vibration listening, the sonic boom and melee attack, the heartbeat and
//! tendril animations, the model and its emissive layers. Its brain
//! (`WardenAi`) is in `warden_brain`.
use super::{
    Damage, Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, Species, TargetChange, Who,
    anim::{Poses, State},
    body_anim::Animations,
    path::PathType,
    teams::TeamsView,
    warden_brain::{self, Brain},
};
use crate::fast_hash::FxHashMap;
use crate::health::DamageLevel;
use crate::sculk::{self, Context, Info};
use crate::store::base::EntityBase;
use std::{collections::BTreeMap, f32::consts::PI};
use sunrise_core::geometry::{
    Vec3,
    trig::{DEG_TO_RAD, Mth},
};
use sunrise_core::jmath;
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};
use sunrise_protocol::entity_data::PositionSource;

pub const EMERGE_DURATION: i64 = warden_brain::EMERGE_DURATION as i64;
pub const DIGGING_COOLDOWN: i64 = warden_brain::DIGGING_COOLDOWN;
const DEFAULT_ANGER: i32 = 35;
const PROJECTILE_ANGER: i32 = 10;
const ON_HURT_ANGER_BOOST: i32 = 20;
const MAX_ANGER: i32 = 150;
const DARKNESS_RADIUS: f64 = 20.0;
/// Darkness lasts 260 ticks and is renewed within the last 200.
pub const DARKNESS_DURATION: i32 = 260;
pub const DARKNESS_REAPPLY: i32 = 200;

// AnimState keyframe slots.
pub const ROAR: usize = 0;
pub const SNIFF: usize = 1;
pub const EMERGE: usize = 2;
pub const DIGGING: usize = 3;
pub const ATTACK: usize = 4;
pub const SONIC_BOOM: usize = 5;
// AnimState values: tendril and heart animation (ticks, 10 at the start).
pub const TENDRIL: usize = 0;
pub const HEART: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pose {
    #[default]
    Standing,
    Emerging,
    Digging,
    Roaring,
    Sniffing,
}
impl Pose {
    fn code(self) -> i32 {
        match self {
            Self::Standing => 0,
            Self::Emerging => 1,
            Self::Digging => 2,
            Self::Roaring => 3,
            Self::Sniffing => 4,
        }
    }
    fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Emerging,
            2 => Self::Digging,
            3 => Self::Roaring,
            4 => Self::Sniffing,
            _ => Self::Standing,
        }
    }
}
/// `Pose.id` of the poses a warden takes (`sync::pose_id`).
pub fn pose_id(m: &Mob) -> u8 {
    match pose(m) {
        Pose::Standing => 0,
        Pose::Roaring => 11,
        Pose::Sniffing => 12,
        Pose::Emerging => 13,
        Pose::Digging => 14,
    }
}
/// `Entity.onSyncedDataUpdated(DATA_POSE)` on a client.
pub(super) fn set_pose_id(m: &mut Mob, base: &EntityBase, id: u8) {
    set_pose(
        m,
        base,
        match id {
            11 => Pose::Roaring,
            12 => Pose::Sniffing,
            13 => Pose::Emerging,
            14 => Pose::Digging,
            _ => Pose::Standing,
        },
    );
}
/// The warden's pose (kept in `Extra.counter` so it can be read while the
/// brain is being ticked).
pub fn pose(m: &Mob) -> Pose {
    Pose::from_code(m.extra.counter)
}
pub fn digging_or_emerging(m: &Mob) -> bool {
    matches!(pose(m), Pose::Digging | Pose::Emerging)
}
/// `Entity.setPose`, with `onSyncedDataUpdated` starting the keyframes.
pub(super) fn set_pose(m: &mut Mob, base: &EntityBase, new: Pose) {
    if pose(m) == new {
        return;
    }
    m.extra.counter = new.code();
    let age = base.tick_count as f32;
    match new {
        Pose::Emerging => m.anim.states[EMERGE].start(age),
        Pose::Digging => m.anim.states[DIGGING].start(age),
        Pose::Roaring => m.anim.states[ROAR].start(age),
        Pose::Sniffing => m.anim.states[SNIFF].start(age),
        Pose::Standing => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AngerLevel {
    Calm,
    Agitated,
    Angry,
}
impl AngerLevel {
    pub(crate) fn by_anger(anger: i32) -> Self {
        if anger >= 80 {
            Self::Angry
        } else if anger >= 40 {
            Self::Agitated
        } else {
            Self::Calm
        }
    }
    pub fn minimum(self) -> i32 {
        match self {
            Self::Calm => 0,
            Self::Agitated => 40,
            Self::Angry => 80,
        }
    }
    pub(crate) fn is_angry(self) -> bool {
        self == Self::Angry
    }
    pub fn ambient_sound(self) -> &'static str {
        match self {
            Self::Calm => "entity.warden.ambient",
            Self::Agitated => "entity.warden.agitated",
            Self::Angry => "entity.warden.angry",
        }
    }
    pub(crate) fn listening_sound(self) -> &'static str {
        match self {
            Self::Calm => "entity.warden.listening",
            _ => "entity.warden.listening_angry",
        }
    }
}

/// `AngerManagement`: anger per suspect, highest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AngerManagement {
    suspects: Vec<Who>,
    anger: FxHashMap<Who, i32>, // LOOKUP
    /// `angerByUuid`: the suspects that are not in the level, kept by UUID so
    /// their anger goes on calming down while they are away and finds them
    /// again when they come back. `Who` cannot carry one of those (its mobs are
    /// live ids), which is why a save writes this half as UUIDs.
    unloaded: BTreeMap<[i32; 4], i32>, // LOOKUP
    /// `conversionDelay`: the anger ticks left before `unloaded` is looked up
    /// in the level again. Vanilla draws the first value from a thread-local
    /// `RandomSource` (0..=2 ticks); a fresh anger starts at 0 here, the fastest
    /// of those, since the mob layer has no such stream and drawing from the
    /// mob's own random would shift that stream's parity.
    conversion_delay: i32,
    highest: i32,
    /// The UUID of the player `Who::Player` stands for in `anger` (#486):
    /// vanilla keys a player suspect by its entity, so a save names that
    /// player. Recorded when a player raises the anger or is found again by
    /// UUID; `None` when no player suspect is known, and then a save writes
    /// no pair for it rather than a made-up UUID.
    player: Option<[i32; 4]>,
}
/// `AngerManagement.CONVERSION_DELAY`: anger ticks between two lookups of the
/// suspects that are away.
const CONVERSION_DELAY: i32 = 2;
impl AngerManagement {
    /// `new AngerManagement(filter, List<Pair<UUID, Integer>>)`: a saved anger
    /// starts with every suspect in the UUID map. The live map fills up again as
    /// the ticks find them in the level (`convertFromUuids`).
    pub fn from_saved(pairs: impl IntoIterator<Item = ([i32; 4], i32)>) -> Self {
        Self {
            unloaded: pairs.into_iter().collect(),
            ..Self::default()
        }
    }
    /// The suspects that are not in the level, by UUID, angriest first: what a
    /// save writes after the loaded ones (`createUuidAngerPairs` lists the
    /// suspects, then this map).
    pub fn unloaded(&self) -> impl Iterator<Item = ([i32; 4], i32)> + '_ {
        // ORDER-FREE: sorted by anger below; ties keep UUID order, which only orders a save's pairs.
        let mut pairs: Vec<([i32; 4], i32)> = self.unloaded.iter().map(|(u, a)| (*u, *a)).collect();
        pairs.sort_by_key(|(_, anger)| std::cmp::Reverse(*anger));
        pairs.into_iter()
    }
    /// One anger tick (`Warden.customServerAiStep` runs it every 20 game
    /// ticks): the UUIDs that are due are looked up in the level, then every
    /// suspect calms by one - the ones that are away, then the ones in the
    /// level, whose invalid are forgotten. `by_uuid` is `Level.getEntity(uuid)`
    /// as a `Who` (`Game::who_by_uuid`); a world that cannot answer resolves
    /// nothing, so those suspects stay away for another tick.
    pub fn tick(&mut self, valid: impl Fn(Who) -> bool, by_uuid: impl Fn([i32; 4]) -> Option<Who>) {
        self.conversion_delay -= 1;
        if self.conversion_delay <= 0 {
            self.convert_from_uuids(by_uuid);
            self.conversion_delay = CONVERSION_DELAY;
        }
        // ORDER-FREE: every away suspect calms by one, independent of order.
        self.unloaded.retain(|_, anger| {
            if *anger <= 1 {
                return false;
            }
            *anger -= 1;
            true
        });
        let mut dropped = Vec::new();
        // ORDER-FREE: each suspect calms or is dropped on its own; forgetting is order-independent.
        for (who, anger) in self.anger.iter_mut() {
            if *anger > 1 && valid(*who) {
                *anger -= 1;
            } else {
                dropped.push(*who);
            }
        }
        for who in dropped {
            self.forget(who);
        }
        self.sort_and_update_highest();
    }
    /// `AngerManagement.convertFromUuids`: a suspect that is back in the level
    /// rejoins the live map with the anger it kept while it was away. One that
    /// is already in the live map was angered again before this lookup: vanilla's
    /// `increaseAnger` would have added the anger kept under its UUID then
    /// (`angerByUuid.removeInt`, uncapped), which the mob layer cannot do as it
    /// knows no UUIDs, so that anger is added here.
    fn convert_from_uuids(&mut self, by_uuid: impl Fn([i32; 4]) -> Option<Who>) {
        let away = std::mem::take(&mut self.unloaded);
        for (uuid, anger) in away {
            let who = by_uuid(uuid);
            if who == Some(Who::Player) {
                // `Who::Player` already stands for another player: that one's
                // anger is not this one's, so this pair stays away.
                if self.player.is_some_and(|other| other != uuid)
                    && self.anger.contains_key(&Who::Player)
                {
                    self.unloaded.insert(uuid, anger);
                    continue;
                }
                self.player = Some(uuid);
            }
            match who {
                Some(who) if self.anger.contains_key(&who) => {
                    *self.anger.entry(who).or_default() += anger;
                }
                Some(who) => {
                    self.anger.insert(who, anger);
                    self.suspects.push(who);
                }
                None => {
                    self.unloaded.insert(uuid, anger);
                }
            }
        }
    }
    fn sort_and_update_highest(&mut self) {
        // AngerManagement.Sorter: the angry first, then players, then the
        // angriest; a stable sort keeps the order of ties.
        let anger = self.anger.clone();
        let level = |w: &Who| anger.get(w).copied().unwrap_or(0);
        self.suspects.sort_by(|a, b| {
            let (aa, ab) = (level(a), level(b));
            let (angry_a, angry_b) = (
                AngerLevel::by_anger(aa).is_angry(),
                AngerLevel::by_anger(ab).is_angry(),
            );
            if angry_a != angry_b {
                return if angry_a {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            let (player_a, player_b) = (*a == Who::Player, *b == Who::Player);
            if player_a != player_b {
                return if player_a {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            ab.cmp(&aa)
        });
        self.highest = match self.suspects.len() {
            0 => 0,
            1 => level(&self.suspects[0]),
            _ => self.suspects.iter().map(&level).max().unwrap_or(0),
        };
    }
    /// `increaseAnger`: the entity's new anger (at most 150).
    pub fn increase(&mut self, who: Who, amount: i32) -> i32 {
        let new_suspect = !self.anger.contains_key(&who);
        let current = (self.anger.get(&who).copied().unwrap_or(0) + amount).min(MAX_ANGER);
        self.anger.insert(who, current);
        if new_suspect {
            self.suspects.push(who);
        }
        self.sort_and_update_highest();
        current
    }
    /// `increaseAnger` for a player suspect, whose entity is the player with
    /// `uuid` (`None`: one the world can't name). Another identity than the one
    /// `Who::Player` stands for, a change to or from `None` included, is another
    /// entity: the old one's live anger goes under its own UUID when it has one,
    /// and the binding is forgotten. As vanilla, the increase is capped first, and
    /// a new suspect then gets the anger kept under its UUID while it was away
    /// (`angerByUuid.removeInt(entity.getUUID())`), uncapped.
    pub(crate) fn increase_player(&mut self, uuid: Option<[i32; 4]>, amount: i32) -> i32 {
        if self.player != uuid
            && let Some(anger) = self.anger.get(&Who::Player).copied()
        {
            if let Some(old) = self.player {
                *self.unloaded.entry(old).or_default() += anger;
            }
            self.forget(Who::Player);
        }
        let new_suspect = !self.anger.contains_key(&Who::Player);
        self.player = uuid;
        let mut current = self.increase(Who::Player, amount);
        if new_suspect && let Some(kept) = uuid.and_then(|uuid| self.unloaded.remove(&uuid)) {
            current += kept;
            self.anger.insert(Who::Player, current);
            self.sort_and_update_highest();
        }
        current
    }
    /// The UUID of the player suspect, when it is known.
    pub fn player_uuid(&self) -> Option<[i32; 4]> {
        self.player
    }
    pub fn clear(&mut self, who: Who) {
        self.forget(who);
        self.sort_and_update_highest();
    }
    fn forget(&mut self, who: Who) {
        self.anger.remove(&who);
        self.suspects.retain(|s| *s != who);
        if who == Who::Player {
            self.player = None;
        }
    }
    /// `getActiveAnger`: the target's anger, or the highest when there is none.
    pub fn active_anger(&self, target: Option<Who>) -> i32 {
        match target {
            None => self.highest,
            Some(t) => self.anger.get(&t).copied().unwrap_or(0),
        }
    }
    /// `getActiveEntity`: the first suspect that can still be targeted.
    pub(crate) fn active_entity(&self, can_target: impl Fn(Who) -> bool) -> Option<Who> {
        self.suspects.iter().copied().find(|w| can_target(*w))
    }
    pub(crate) fn anger_of(&self, who: Who) -> i32 {
        self.anger.get(&who).copied().unwrap_or(0)
    }
    pub fn suspects(&self) -> &[Who] {
        &self.suspects
    }
}

/// `ATTACK_TARGET` stores an entity, not a loan of whichever player the tick sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AttackTarget {
    pub(super) who: Who,
    pub(super) player_id: Option<u32>,
}

impl AttackTarget {
    pub(super) fn new(who: Who, player_id: Option<u32>) -> Self {
        Self {
            who,
            player_id: if who == Who::Player { player_id } else { None },
        }
    }

    fn id(self) -> Option<u32> {
        match self.who {
            Who::Mob(id) => Some(id),
            Who::Player => self.player_id,
        }
    }
}

/// The warden's state: anger, its vibration listener and its brain.
#[derive(Clone, Debug, Default)]
pub struct Warden {
    pub anger: AngerManagement,
    pub vibration: sculk::Data,
    pub brain: Brain,
    /// Attackers noted by `hurtServer` and not yet reacted to.
    hurt_by: Vec<(Option<AttackTarget>, bool)>,
}
impl Warden {
    pub fn target(&self) -> Option<Who> {
        self.brain.mem.target()
    }
    pub fn has_pending_hurt(&self) -> bool {
        !self.hurt_by.is_empty()
    }
}

pub fn register(m: &mut Mob) {
    // The brain at construction; authoritative mobs stage mod behaviors for it
    // when `attach_mod_parts` runs.
    let generation = m.next_brain_generation();
    let st = Warden {
        brain: Brain::new(generation, 0),
        ..Warden::default()
    };
    m.extra.warden = Some(Box::new(st));
    m.stage_brain_behaviors(super::mod_behaviors::BehaviorTarget::Warden(generation));
    m.ai.nav.can_float = true;
    m.set_malus(PathType::UnpassableRail, 0.0);
    m.set_malus(PathType::Damaging, 8.0);
    m.set_malus(PathType::PowderSnow, 8.0);
    m.set_malus(PathType::Lava, 8.0);
    m.set_malus(PathType::Fire, 0.0);
    m.set_malus(PathType::FireInNeighbor, 0.0);
    // Brain.Provider.makeBrain: the sensors start on a random phase.
    delay_sensors(m);
}
/// `Sensor.randomlyDelayStart` for the warden's two sensors, from its random.
pub fn delay_sensors(m: &mut Mob) {
    if let Some(mut st) = m.extra.warden.take() {
        st.brain.delay_sensors(&mut m.random);
        m.extra.warden = Some(st);
    }
}
/// A brain whose `RunOne` shuffles with `seed` (vanilla seeds it from the
/// clock; harnesses seed both sides alike), its sensors delayed again.
pub fn init_brain(m: &mut Mob, seed: i64) {
    let generation = m.next_brain_generation();
    let mut built = false;
    if let Some(st) = m.extra.warden.as_mut() {
        let mem = std::mem::take(&mut st.brain.mem);
        st.brain = Brain::new(generation, seed);
        st.brain.mem = mem;
        built = true;
    }
    delay_sensors(m);
    if built {
        m.stage_brain_behaviors(super::mod_behaviors::BehaviorTarget::Warden(generation));
    }
}
/// `Warden.finalizeSpawn`: a minute until it digs back down; a summoned
/// warden climbs out of the ground first.
pub fn finalize(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    triggered: bool,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.warden.is_none() {
        return;
    }
    warden_brain::mem(m)
        .dig_cooldown
        .set_ttl((), DIGGING_COOLDOWN);
    if triggered {
        set_pose(m, base, Pose::Emerging);
        warden_brain::mem(m)
            .is_emerging
            .set_ttl((), EMERGE_DURATION);
        sound(base, synced, "entity.warden.agitated", 5.0, 1.0, events);
    }
}
fn at(base: &EntityBase) -> [f64; 3] {
    base.position().components()
}
/// `Entity.playSound`: nothing from a silent warden.
fn sound(
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    name: &'static str,
    volume: f32,
    pitch: f32,
    events: &mut Vec<MobEvent>,
) {
    if !synced.silent() {
        events.push(MobEvent::Sound(name, at(base), volume, pitch));
    }
}
fn closer_than(base: &EntityBase, p: Vec3, horizontal: f64, vertical: f64) -> bool {
    let position = base.position();
    let (dx, dy, dz) = (p.x - position.x, p.y - position.y, p.z - position.z);
    dx * dx + dz * dz < horizontal * horizontal && dy * dy < vertical * vertical
}

// ---- entity facts ----

/// `Entity.isAlliedTo`: `source` on `warden`'s team (`Team.isAlliedTo`).
fn allied(teams: TeamsView<'_>, warden: u32, source: Option<Who>) -> bool {
    let Some(source) = source else {
        return false;
    };
    crate::scoreboard::teams_allied(teams.of(Who::Mob(warden)), teams.of(source))
}
/// A `GameEvent.Context` as this warden reads it: `canReceiveVibration`
/// refuses a living source its `canTargetEntity` rejects, allies included.
pub fn heard_by(ctx: Context, teams: TeamsView<'_>, warden: u32) -> Context {
    Context {
        targetable: ctx.targetable
            && !allied(teams, warden, ctx.source.and_then(|source| source.actor())),
        ..ctx
    }
}

/// The mob part of `Warden.canTargetEntity` that a `GameEvent.Context`'s
/// `targetable` flag carries: alive, not a warden, not invulnerable.
pub fn can_be_targeted(m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> bool {
    synced.alive() && m.species() != Species::Warden && !m.is_invulnerable(base)
}

/// `Warden.canTargetEntity`: living, neither creative nor spectator, not a
/// warden, not an armor stand, not an ally, not invulnerable, alive.
pub(crate) fn can_target(w: &MobWorld, warden: u32, who: Who) -> bool {
    let targetable = match who {
        Who::Player => w
            .selected_player()
            .is_some_and(|p| p.alive && !p.creative && !p.spectator),
        Who::Mob(id) => {
            w.seen(id)
                .is_some_and(|s| s.alive && s.species != Species::Warden && !s.invulnerable)
                || w.dragon
                    .is_some_and(|(dragon, target)| dragon == id && target.alive)
        }
    };
    targetable && !allied(w.teams, warden, Some(who))
}
fn position_of(w: &MobWorld, who: Who) -> Option<Vec3> {
    w.target_info(who).map(|t| t.position)
}

// ---- anger ----

/// `Warden.increaseAngerAt`.
pub(super) fn increase_anger(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    who: Option<Who>,
    amount: i32,
    play_sound: bool,
    events: &mut Vec<MobEvent>,
) {
    let Some(who) = who else { return };
    if synced.no_ai() || !can_target(w, base.id.get(), who) {
        return;
    }
    warden_brain::set_dig_cooldown(m);
    let Some(st) = m.extra.warden.as_mut() else {
        return;
    };
    let maybe_switch = st.target() != Some(Who::Player);
    let new = match who {
        // The selected player's verified identity: `None` where the view
        // stands for nobody the world can name (no UUID yet, a fake player).
        Who::Player => st
            .anger
            .increase_player(w.selected_player_identity().map(|(uuid, _)| uuid), amount),
        Who::Mob(_) => st.anger.increase(who, amount),
    };
    if who == Who::Player
        && maybe_switch
        && AngerLevel::by_anger(new).is_angry()
        && warden_brain::mem(m).attack_target.present()
        && let TargetChange::Set(target) = w.change_target(m, base, synced, true, None)
    {
        warden_brain::mem(m).set_target(target, w.selected_player_identity().map(|(_, id)| id));
    }
    if play_sound && pose(m) != Pose::Roaring {
        let level = anger_level(m);
        let pitch = m.voice_pitch();
        sound(base, synced, level.listening_sound(), 10.0, pitch, events);
    }
}
/// `Warden.getEntityAngryAt`.
pub(super) fn entity_angry_at(m: &Mob, base: &EntityBase, w: &MobWorld) -> Option<Who> {
    let st = m.extra.warden.as_ref()?;
    if anger_level(m).is_angry() {
        st.anger.active_entity(|e| can_target(w, base.id.get(), e))
    } else {
        None
    }
}
/// `Warden.getAngerLevel`.
pub(crate) fn anger_level(m: &Mob) -> AngerLevel {
    m.extra.warden.as_ref().map_or(AngerLevel::Calm, |s| {
        AngerLevel::by_anger(s.anger.active_anger(s.target()))
    })
}

// ---- damage ----

/// `Warden.isInvulnerableTo`: while digging or emerging.
pub(crate) fn accepts_damage(m: &Mob, source: &Damage, tags: &TagGeneration) -> bool {
    !(digging_or_emerging(m) && !source.has(DamageTypeTag::BypassesInvulnerability, tags))
}
/// `Warden.hurtServer`'s reaction, handled at the warden's next tick.
pub fn hurt(
    m: &mut Mob,
    synced: MobSyncedRef<'_>,
    source: &Damage,
    attack: &crate::health::Attack,
) {
    if synced.no_ai() || digging_or_emerging(m) {
        return;
    }
    let direct = attack.is_direct(source);
    if let Some(st) = m.extra.warden.as_mut() {
        let attacker = source.attacker.map(|who| {
            AttackTarget::new(
                who,
                u32::try_from(attack.attacker).ok().filter(|id| *id != 0),
            )
        });
        st.hurt_by.push((attacker, direct));
    }
}
/// The rest of `Warden.hurtServer`.
pub fn handle_hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    let hurt = m
        .extra
        .warden
        .as_mut()
        .map(|st| std::mem::take(&mut st.hurt_by))
        .unwrap_or_default();
    for (attacker, direct) in hurt {
        increase_anger(
            m,
            base,
            synced,
            w,
            attacker.map(|target| target.who),
            AngerLevel::Angry.minimum() + ON_HURT_ANGER_BOOST,
            false,
            events,
        );
        if !warden_brain::mem(m).attack_target.present()
            && let Some(target) = attacker
            && let Some(p) = position_of(w, target.who)
            && (direct || m.distance_sqr(base, p) < 25.0)
        {
            warden_brain::set_attack_target(m, base, synced, w, target);
        }
    }
}
/// `Warden.doPush`: touching something angers it (once a second).
pub fn do_push(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    who: Who,
    events: &mut Vec<MobEvent>,
) {
    if synced.no_ai() || m.extra.warden.is_none() || warden_brain::mem(m).touch_cooldown.present() {
        return;
    }
    warden_brain::mem(m).touch_cooldown.set_ttl((), 20);
    increase_anger(m, base, synced, w, Some(who), DEFAULT_ANGER, true, events);
    if let Some(t) = w.target_info(who) {
        let block = [
            t.position.x.floor() as i32,
            t.position.y.floor() as i32,
            t.position.z.floor() as i32,
        ];
        warden_brain::set_disturbance(m, base, w, block);
    }
}
/// `Warden.doHurtTarget`: the attack keyframes (entity event 4), the impact
/// sound, a sonic boom cooldown, then `Mob.doHurtTarget`.
pub(super) fn do_hurt_target(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    target: Who,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    m.anim.states[ROAR].stop();
    m.anim.states[ATTACK].start(base.tick_count as f32);
    events.push(MobEvent::EntityEvent {
        mob: base.id.get(),
        event: 4,
        at: at(base),
    });
    let pitch = m.voice_pitch();
    sound(
        base,
        synced.read(),
        "entity.warden.attack_impact",
        10.0,
        pitch,
        events,
    );
    warden_brain::mem(m).sonic_boom_cooldown.set_ttl((), 40);
    let mut cx = warden_brain::cx(base, synced, w, level, events);
    super::ai::do_hurt_target(m, target, &mut cx);
}

/// The brain's attack target (`Warden.getTarget` before `asValidTarget`).
pub fn brain_target(m: &Mob) -> Option<Who> {
    warden_brain::mem_ref(m)?.target()
}

/// Identity in the raw brain slot, before the caller checks the live entity.
/// A probe without a verified player can still model the AI view, but cannot name an entity.
pub fn brain_target_id(m: &Mob) -> Option<u32> {
    warden_brain::mem_ref(m)?.attack_target.value()?.id()
}

// ---- vibrations ----

/// `Warden.VibrationUser.canReceiveVibration`.
pub(crate) fn can_receive_vibration(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    _now: i64,
    ctx: &Context,
) -> bool {
    let Some(st) = m.extra.warden.as_ref() else {
        return false;
    };
    !synced.no_ai()
        && synced.alive()
        && !st.brain.mem.vibration_cooldown.present()
        && !digging_or_emerging(m)
        && (!ctx.living || ctx.targetable)
}
/// `VibrationSystem.Listener.handleGameEvent` for the warden: a free
/// listener within 16 blocks of its eyes schedules what it can hear.
/// `occluded` is `VibrationSystem.Listener.isOccluded`. Returns true when a
/// sneaking player's step was avoided (AVOID_VIBRATION) instead.
pub fn listen(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    now: i64,
    event: &'static str,
    pos: [f64; 3],
    ctx: &Context,
    tags: &sculk::EventTags,
    occluded: impl Fn([f64; 3], [f64; 3]) -> bool,
) -> bool {
    let position = base.position();
    let eye = [position.x, position.y + m.kind.eye_height, position.z];
    let Some(st) = m.extra.warden.as_ref() else {
        return false;
    };
    if st.vibration.current.is_some() {
        return false;
    }
    let block = |p: [f64; 3]| p.map(|v| i64::from(v.floor() as i32));
    let (source, listener) = (block(pos), block(eye));
    let d = [0, 1, 2].map(|i| source[i] - listener[i]);
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 256 {
        return false;
    }
    // isValidVibration: the warden can trigger avoid vibration.
    let listens = sculk::warden_can_listen(tags, event);
    if listens
        && ctx.source == Some(Who::Player.into())
        && !ctx.spectator
        && ctx.stepping_carefully
        && sculk::ignored_when_sneaking(tags, event)
    {
        return true;
    }
    if !sculk::valid_vibration(tags, listens, event, ctx)
        || !can_receive_vibration(m, synced, i64::from(base.tick_count), ctx)
        || occluded(pos, eye)
    {
        return false;
    }
    let d = [pos[0] - eye[0], pos[1] - eye[1], pos[2] - eye[2]];
    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
    if let Some(st) = m.extra.warden.as_mut() {
        st.vibration.schedule(
            Info {
                event,
                distance,
                pos,
                source: ctx.source,
                owner: ctx.owner,
                source_uuid: ctx.source_uuid,
                owner_uuid: ctx.owner_uuid,
            },
            now,
        );
    }
    false
}
/// `Level.gameEvent` for the mobs' own movement events from `from` on, as
/// the mob AI probe has no sculk layer: every warden's listener hears them.
pub fn hear_mob_events(
    mobs: &mut impl super::MobRows,
    events: &[MobEvent],
    from: usize,
    w: &MobWorld,
    tags: &sculk::EventTags,
) {
    let mut wardens = Vec::new();
    mobs.for_each(&mut |r| {
        if r.mob.extra.warden.is_some() {
            wardens.push(r.base.key());
        }
    });
    for e in &events[from..] {
        let MobEvent::GameEvent {
            event,
            at,
            source,
            state,
        } = *e
        else {
            continue;
        };
        let who = mobs.key_of(source).and_then(|key| mobs.row(key)).map(|r| {
            (
                r.mob.species() == Species::Warden,
                can_be_targeted(r.mob, r.base, r.synced),
            )
        });
        let name = &w.facts.get(state).name;
        let ctx = Context {
            source: Some(Who::Mob(source).into()),
            affected_state: Some(state),
            dampening_state: w.has_tag("minecraft:dampens_vibrations", name),
            dampens: who.is_some_and(|(warden, _)| warden),
            targetable: who.is_some_and(|(_, targetable)| targetable),
            living: true,
            ..Context::default()
        };
        for &key in &wardens {
            let Some(t) = mobs.row_mut(key) else {
                continue;
            };
            let ctx = heard_by(ctx, w.teams, t.base.id.get());
            listen(
                t.mob,
                t.base,
                t.synced.read(),
                w.game_time,
                event,
                at,
                &ctx,
                tags,
                |a, b| {
                    sculk::is_occluded(a, b, |p| {
                        let block = w.world.block(p.x, p.y, p.z);
                        w.has_tag(
                            "minecraft:occludes_vibration_signals",
                            &w.facts.get(block).name,
                        )
                    })
                },
            );
        }
    }
}
/// `Warden.VibrationUser.onReceiveVibration`.
fn receive_vibration(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    info: Info,
    events: &mut Vec<MobEvent>,
) {
    if !synced.alive() {
        return;
    }
    warden_brain::mem(m).vibration_cooldown.set_ttl((), 40);
    // Entity event 61: the tendrils twitch.
    m.anim.v[TENDRIL] = 10.0;
    events.push(MobEvent::EntityEvent {
        mob: base.id.get(),
        event: 61,
        at: at(base),
    });
    let pitch = m.voice_pitch();
    sound(
        base,
        synced,
        "entity.warden.tendril_clicks",
        5.0,
        pitch,
        events,
    );
    let origin = [
        info.pos[0].floor() as i32,
        info.pos[1].floor() as i32,
        info.pos[2].floor() as i32,
    ];
    let mut suspicious = origin;
    if let Some(owner) = info.owner {
        if let Some(p) = position_of(w, owner)
            && m.distance_sqr(base, p) < 900.0
        {
            if warden_brain::mem(m).recent_projectile.present() {
                if can_target(w, base.id.get(), owner)
                    && let Some(t) = w.target_info(owner)
                {
                    suspicious = [
                        t.position.x.floor() as i32,
                        t.position.y.floor() as i32,
                        t.position.z.floor() as i32,
                    ];
                }
                increase_anger(m, base, synced, w, Some(owner), DEFAULT_ANGER, true, events);
            } else {
                increase_anger(
                    m,
                    base,
                    synced,
                    w,
                    Some(owner),
                    PROJECTILE_ANGER,
                    true,
                    events,
                );
            }
        }
        warden_brain::mem(m).recent_projectile.set_ttl((), 100);
    } else {
        increase_anger(
            m,
            base,
            synced,
            w,
            info.source.and_then(|s| s.actor()),
            DEFAULT_ANGER,
            true,
            events,
        );
    }
    if !anger_level(m).is_angry() {
        let active = m
            .extra
            .warden
            .as_ref()
            .and_then(|st| st.anger.active_entity(|e| can_target(w, base.id.get(), e)));
        if info.owner.is_some() || active.is_none() || active == info.source.and_then(|s| s.actor())
        {
            warden_brain::set_disturbance(m, base, w, suspicious);
        }
    }
}

// ---- the server tick ----

/// `Warden.tick` before `super.tick()`: the vibration ticker, and
/// persistence keeping the dig cooldown.
pub fn pre_tick(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.warden.is_none() {
        return;
    }
    let tick = m
        .extra
        .warden
        .as_mut()
        .map(|st| {
            st.vibration
                .tick(w.game_time, true, false, |d| d.floor() as i32)
        })
        .unwrap_or_default();
    if let Some((info, travel)) = tick.started {
        let position = base.position();
        let eye = [position.x, position.y + m.kind.eye_height, position.z];
        events.push(MobEvent::Vibration {
            from: info.pos,
            to: eye,
            ticks: travel,
            // `Warden.VibrationUser`: `new EntityPositionSource(warden,
            // warden.getEyeHeight())`.
            source: PositionSource::Entity {
                id: base.id.get() as i32,
                y_offset: m.kind.eye_height as f32,
            },
        });
    }
    if let Some(info) = tick.received {
        receive_vibration(m, base, synced, w, info, events);
    }
    if m.persistent || super::ai::requires_custom_persistence(base.id.get(), m, synced, w.rides) {
        warden_brain::set_dig_cooldown(m);
    }
}
/// `Warden.customServerAiStep`: the brain, the darkness pulse, anger and
/// the activity.
pub fn server_ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.warden.is_none() {
        return;
    }
    handle_hurt(m, base, synced.read(), w, events);
    warden_brain::tick(m, base, synced, w, level, events);
    if (i64::from(base.tick_count) + i64::from(base.id.get())) % 120 == 0 {
        events.push(MobEvent::Darkness {
            at: at(base),
            radius: DARKNESS_RADIUS,
        });
    }
    if base.tick_count.is_multiple_of(20)
        && let Some(st) = m.extra.warden.as_mut()
    {
        st.anger.tick(
            |who| can_target(w, base.id.get(), who),
            |uuid| w.who_by_uuid(uuid),
        );
        let anger = st.anger.active_anger(st.target());
        if let Some(slots) = synced.species_mut() {
            slots.set_client_anger(anger);
        }
    }
    let target_change = m.extra.warden.as_ref().and_then(|st| {
        st.brain
            .will_clear_attack_target()
            .then(|| st.brain.mem.attack_target.value())
    });
    let target_change =
        target_change.map(
            |original| match w.change_target(m, base, synced.read(), true, None) {
                TargetChange::Keep => original,
                TargetChange::Set(target) => target.map(|who| {
                    AttackTarget::new(who, w.selected_player_identity().map(|(_, id)| id))
                }),
            },
        );
    if let Some(st) = m.extra.warden.as_mut() {
        st.brain.update_activity();
        if let Some(target) = target_change {
            st.brain.mem.attack_target.set_opt(target);
        }
    }
}
/// `SonicBoom.tick`: face the target; once the sound delay is over, the
/// beam, the sound, the damage and the knockback.
pub(super) fn tick_sonic_boom(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    let Some(target) = warden_brain::mem(m).target() else {
        return;
    };
    if let Some(t) = w.target_info(target) {
        m.look_at([t.position.x, t.position.y, t.position.z]);
    }
    let mm = warden_brain::mem(m);
    if mm.sonic_boom_sound_delay.present() || mm.sonic_boom_sound_cooldown.present() {
        return;
    }
    mm.sonic_boom_sound_cooldown.set_ttl((), 60 - 34);
    if !can_target(w, base.id.get(), target) {
        return;
    }
    let Some(t) = w.target_info(target) else {
        return;
    };
    if !closer_than(base, t.position, 15.0, 20.0) {
        return;
    }
    // The chest attachment: 1.6 up and 0.0 forward.
    let position = base.position();
    let source = [position.x, position.y + 1.6, position.z];
    let eye = [t.position.x, t.eye_y, t.position.z];
    let delta = [eye[0] - source[0], eye[1] - source[1], eye[2] - source[2]];
    let length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    let normal = if length < 1.0e-5 {
        [0.0; 3]
    } else {
        [delta[0] / length, delta[1] / length, delta[2] / length]
    };
    let steps = length.floor() as i32 + 7;
    for i in 1..steps {
        let d = f64::from(i);
        events.push(MobEvent::Particles {
            kind: "sonic_boom",
            at: [
                source[0] + normal[0] * d,
                source[1] + normal[1] * d,
                source[2] + normal[2] * d,
            ],
            count: 0,
        });
    }
    sound(base, synced, "entity.warden.sonic_boom", 3.0, 1.0, events);
    let event = MobEvent::SonicBoom {
        target,
        attacker: base.id.get(),
        from: at(base),
        direction: normal,
    };
    events.push(if target == Who::Player {
        w.route_player_event(event)
    } else {
        event
    });
}
/// `Warden.tick` off the window's client: the heart's clock, the tendril and
/// heart animations, digging crumbs, and keyframes that ended. The heartbeat
/// sound is `playLocalSound` in the client branch, which a server never runs
/// or sends, so nothing is played or drawn from the random here: the window's
/// own `client_tick` plays it.
pub fn ai_step(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    heartbeat(m, base, synced);
    animate(m, base, events);
}
/// The heart's beat on its clock, from the client's anger level: whether
/// this tick has one (its sound is the caller's).
fn heartbeat(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> bool {
    if m.extra.warden.is_none() {
        return false;
    }
    let Some(client_anger) = synced.species().and_then(|s| s.client_anger()) else {
        return false;
    };
    let delay = heart_beat_delay(client_anger);
    let beat = i64::from(base.tick_count) % i64::from(delay) == 0;
    if beat {
        m.anim.v[HEART] = 10.0;
    }
    beat
}
/// `Warden.tick` on a client that is not the server: the heartbeat, the heart
/// and tendril animations and the keyframes that ended. The heartbeat is
/// `playLocalSound`, so the server never sends it and each client plays its
/// own; `Warden.clientDiggingParticles` is the client's own work too, so the
/// events are handed back to the caller.
pub fn client_tick(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    m.anim.vo = m.anim.v;
    if heartbeat(m, base, synced) && !synced.silent() {
        let pitch = m.voice_pitch();
        events.push(MobEvent::LocalSound(
            "entity.warden.heartbeat",
            at(base),
            5.0,
            pitch,
        ));
    }
    animate(m, base, events);
}
fn animate(m: &mut Mob, base: &EntityBase, events: &mut Vec<MobEvent>) {
    // The animation values count down after the sync of the last tick.
    for slot in [TENDRIL, HEART] {
        if m.anim.v[slot] > 0.0 {
            m.anim.v[slot] -= 1.0;
        }
    }
    let age = base.tick_count as f32;
    let digging_clock = |m: &Mob, slot: usize| {
        m.anim.states[slot]
            .millis(age)
            .is_some_and(|ms| (ms as f32) < 4500.0)
    };
    match pose(m) {
        Pose::Emerging if digging_clock(m, EMERGE) => {
            events.push(MobEvent::DigParticles { at: at(base) })
        }
        Pose::Digging if digging_clock(m, DIGGING) => {
            events.push(MobEvent::DigParticles { at: at(base) })
        }
        _ => {}
    }
    // Poses that ended stop their keyframes.
    let p = pose(m);
    if p != Pose::Roaring {
        m.anim.states[ROAR].stop();
    }
    if p != Pose::Sniffing {
        m.anim.states[SNIFF].stop();
    }
    if p != Pose::Emerging {
        m.anim.states[EMERGE].stop();
    }
    if p != Pose::Digging {
        m.anim.states[DIGGING].stop();
    }
    if m.anim.states[ATTACK]
        .millis(age)
        .is_some_and(|ms| ms > 1000)
    {
        m.anim.states[ATTACK].stop();
    }
    if m.anim.states[SONIC_BOOM]
        .millis(age)
        .is_some_and(|ms| ms > 3500)
    {
        m.anim.states[SONIC_BOOM].stop();
    }
}
/// Test aid: the minute of calm ran out.
pub fn expire_dig_cooldown(m: &mut Mob) {
    if m.extra.warden.is_some() {
        let mm = warden_brain::mem(m);
        mm.dig_cooldown.clear();
        mm.attack_target.clear();
        mm.roar_target.clear();
    }
}
/// The warden's state for the control socket.
pub fn describe(m: &Mob) -> Option<serde_json::Value> {
    let st = m.extra.warden.as_ref()?;
    let anger: Vec<String> = st
        .anger
        .suspects()
        .iter()
        .map(|w| format!("{w:?}={}", st.anger.anger_of(*w)))
        .collect();
    let (activities, memories) = warden_brain::describe(m).unwrap_or_default();
    Some(serde_json::json!({
        "pose": format!("{:?}", pose(m)),
        "activities": activities,
        "memories": memories,
        "anger_level": format!("{:?}", anger_level(m)),
        "anger": anger,
        "vibration": st.vibration.current.map(|i| i.event),
    }))
}
/// `Warden.getHeartBeatDelay`.
pub(crate) fn heart_beat_delay(client_anger: i32) -> i32 {
    let anger = client_anger as f32 / AngerLevel::Angry.minimum() as f32;
    40 - (anger.clamp(0.0, 1.0) * 30.0).floor() as i32
}
/// `Warden.getAmbientSound`: none while roaring, digging or emerging.
pub fn ambient_sound(m: &Mob) -> Option<&'static str> {
    if pose(m) == Pose::Roaring || digging_or_emerging(m) {
        None
    } else {
        Some(anger_level(m).ambient_sound())
    }
}
/// `getTendrilAnimation` / `getHeartAnimation` at the partial tick.
pub(crate) fn tendril_animation(m: &Mob, partial: f32) -> f32 {
    m.anim.lerp(TENDRIL, partial) / 10.0
}
pub(crate) fn heart_animation(m: &Mob, partial: f32) -> f32 {
    m.anim.lerp(HEART, partial) / 10.0
}

// ---- model ----

/// `WardenModel.setupAnim`.
pub fn anim(m: &Mob, s: &State, p: &mut Poses, animations: &Animations) {
    p.xrot("head", s.x_rot * DEG_TO_RAD);
    p.yrot("head", s.y_rot * DEG_TO_RAD);
    // animateWalk
    let speed_modifier = (3.0 * s.speed).min(0.5);
    let adjusted = s.pos * 0.8662;
    let (cos, sin) = (adjusted.mcos(), adjusted.msin());
    let speed_min = speed_modifier.min(0.35);
    let head_z = p.get("head")[5] + 0.3 * sin * speed_modifier;
    p.zrot("head", head_z);
    let head_x = p.get("head")[3] + 1.2 * (adjusted + PI / 2.0).mcos() * speed_min;
    p.xrot("head", head_x);
    p.zrot("body", 0.1 * sin * speed_modifier);
    p.xrot("body", cos * speed_min);
    p.xrot("left_leg", cos * speed_modifier);
    p.xrot("right_leg", (adjusted + PI).mcos() * speed_modifier);
    p.xrot("left_arm", -(0.8 * cos * speed_modifier));
    p.zrot("left_arm", 0.0);
    p.xrot("right_arm", -(0.8 * sin * speed_modifier));
    p.zrot("right_arm", 0.0);
    for (arm, x) in [("left_arm", 13.0), ("right_arm", -13.0)] {
        let a = p.get(arm);
        a[4] = 0.0;
        a[2] = 1.0;
        a[0] = x;
        a[1] = -13.0;
    }
    // animateIdlePose
    let scaled = s.age * 0.1;
    let (wobble_cos, wobble_sin) = (scaled.mcos(), scaled.msin());
    let head_z = p.get("head")[5] + 0.06 * wobble_cos;
    p.zrot("head", head_z);
    let head_x = p.get("head")[3] + 0.06 * wobble_sin;
    p.xrot("head", head_x);
    let body_z = p.get("body")[5] + 0.025 * wobble_sin;
    p.zrot("body", body_z);
    let body_x = p.get("body")[3] + 0.025 * wobble_cos;
    p.xrot("body", body_x);
    // animateTendrils
    let tendril = tendril_animation(m, s.partial)
        * (jmath::cos(f64::from(s.age) * 2.25) * std::f64::consts::PI * f64::from(0.1f32)) as f32;
    p.xrot("left_tendril", tendril);
    p.xrot("right_tendril", -tendril);
    for (slot, name) in [
        (ATTACK, "WARDEN_ATTACK"),
        (SONIC_BOOM, "WARDEN_SONIC_BOOM"),
        (DIGGING, "WARDEN_DIG"),
        (EMERGE, "WARDEN_EMERGE"),
        (ROAR, "WARDEN_ROAR"),
        (SNIFF, "WARDEN_SNIFF"),
    ] {
        if let (Some(ms), Some(a)) = (
            m.anim.states[slot].millis(s.age),
            animations.get(&format!("WardenAnimation.{name}")),
        ) {
            a.apply(ms, 1.0, p);
        }
    }
}
/// The emissive layers of `WardenRenderer`: the bioluminescent skin, the
/// pulsating spots, the tendrils and the heart, as (model, texture, alpha).
pub fn emissive_layers(
    m: &Mob,
    base: &EntityBase,
    partial: f32,
) -> [(&'static str, &'static str, f32); 5] {
    let age = base.tick_count as f32 + partial;
    [
        (
            "warden#bioluminescent",
            "entity/warden/warden_bioluminescent_layer",
            1.0,
        ),
        (
            "warden#pulsating_spots",
            "entity/warden/warden_pulsating_spots_1",
            ((age * 0.045).mcos() * 0.25).max(0.0),
        ),
        (
            "warden#pulsating_spots",
            "entity/warden/warden_pulsating_spots_2",
            ((age * 0.045 + PI).mcos() * 0.25).max(0.0),
        ),
        (
            "warden#tendrils",
            "entity/warden/warden",
            tendril_animation(m, partial),
        ),
        (
            "warden#heart",
            "entity/warden/warden_heart",
            heart_animation(m, partial),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Entity.playSound` checks `isSilent`: a `Silent:1b` warden summoned
    /// out of the ground still growled (#8835).
    #[test]
    fn a_silent_warden_climbs_out_without_a_sound() {
        let sounds = |silent| {
            let mut m = Mob::new(crate::mobs::sensor_scan_tests::kind(), 0.0);
            let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
            register(&mut m);
            let mut synced = MobSyncedWork::for_mob(&m, None);
            synced.set_silent(silent);
            let mut events = Vec::new();
            finalize(&mut m, &base, synced.read(), true, &mut events);
            events
                .iter()
                .filter(|e| matches!(e, MobEvent::Sound(..)))
                .count()
        };
        assert_eq!(sounds(false), 1);
        assert_eq!(sounds(true), 0);
    }

    #[test]
    fn anger_levels_follow_the_thresholds() {
        assert_eq!(AngerLevel::by_anger(0), AngerLevel::Calm);
        assert_eq!(AngerLevel::by_anger(39), AngerLevel::Calm);
        assert_eq!(AngerLevel::by_anger(40), AngerLevel::Agitated);
        assert_eq!(AngerLevel::by_anger(79), AngerLevel::Agitated);
        assert_eq!(AngerLevel::by_anger(80), AngerLevel::Angry);
        assert!(AngerLevel::Angry.is_angry());
        assert_eq!(AngerLevel::Calm.ambient_sound(), "entity.warden.ambient");
        assert_eq!(
            AngerLevel::Agitated.listening_sound(),
            "entity.warden.listening_angry"
        );
    }

    #[test]
    fn a_suspect_angered_again_before_its_lookup_keeps_its_saved_anger() {
        // `increaseAnger` on a new suspect adds what `angerByUuid` kept for it:
        // a reloaded warden angered at the player again before the first lookup
        // keeps both angers, not only the new one.
        let player = [5, 5, 5, 5];
        let mut a = AngerManagement::from_saved([(player, 95)]);
        assert_eq!(a.increase(Who::Player, 35), 35);
        a.tick(|_| true, |u| (u == player).then_some(Who::Player));
        // 35 + 95 = 130, then one anger tick calms it by one.
        assert_eq!(a.anger_of(Who::Player), 129);
        assert_eq!(a.unloaded().count(), 0);
        assert_eq!(a.suspects(), [Who::Player]);
    }

    #[test]
    fn anger_accumulates_to_a_cap_and_decays_each_second() {
        let mut a = AngerManagement::default();
        assert_eq!(a.increase(Who::Player, 35), 35);
        assert_eq!(a.increase(Who::Player, 35), 70);
        assert_eq!(a.increase(Who::Player, 100), 150);
        assert_eq!(a.active_anger(None), 150);
        a.tick(|_| true, |_| None);
        assert_eq!(a.anger_of(Who::Player), 149);
        // An invalid suspect is forgotten.
        a.increase(Who::Mob(3), 10);
        a.tick(|w| w == Who::Player, |_| None);
        assert_eq!(a.anger_of(Who::Mob(3)), 0);
        assert_eq!(a.suspects(), &[Who::Player]);
        // Anger of one point is gone after the next second.
        let mut b = AngerManagement::default();
        b.increase(Who::Mob(1), 1);
        b.tick(|_| true, |_| None);
        assert!(b.suspects().is_empty());
    }

    #[test]
    fn the_angriest_player_comes_first() {
        let mut a = AngerManagement::default();
        a.increase(Who::Mob(1), 90);
        a.increase(Who::Player, 50);
        a.increase(Who::Mob(2), 120);
        // Angry suspects first, the angrier mob before the weaker one...
        assert_eq!(a.suspects(), &[Who::Mob(2), Who::Mob(1), Who::Player]);
        // ...until the player is angry as well: players lead ties of level.
        a.increase(Who::Player, 40);
        assert_eq!(a.suspects()[0], Who::Player);
        assert_eq!(a.active_entity(|w| w != Who::Player), Some(Who::Mob(2)));
        assert_eq!(a.active_anger(Some(Who::Mob(1))), 90);
        assert_eq!(a.active_anger(Some(Who::Mob(9))), 0);
        a.clear(Who::Player);
        assert_eq!(a.suspects(), &[Who::Mob(2), Who::Mob(1)]);
        assert_eq!(a.active_anger(None), 120);
    }

    /// #486: the player suspect is the player who raised the anger. Another
    /// player keeps the first one's anger under the first one's UUID, and a
    /// player found again by UUID is the one the suspect stands for.
    #[test]
    fn a_player_suspect_keeps_its_own_uuid() {
        let (alice, bob) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let mut a = AngerManagement::default();
        assert_eq!(a.increase_player(Some(alice), 35), 35);
        assert_eq!(a.increase_player(Some(alice), 33), 68);
        assert_eq!(a.player_uuid(), Some(alice));
        assert_eq!(a.increase_player(Some(bob), 35), 35);
        assert_eq!(a.player_uuid(), Some(bob));
        assert_eq!(a.anger_of(Who::Player), 35);
        assert_eq!(a.unloaded().collect::<Vec<_>>(), vec![(alice, 68)]);

        let mut back = AngerManagement::from_saved([(alice, 50)]);
        back.tick(|_| true, |uuid| (uuid == alice).then_some(Who::Player));
        assert_eq!(back.player_uuid(), Some(alice));
        assert_eq!(back.anger_of(Who::Player), 49);
        back.clear(Who::Player);
        assert_eq!(back.player_uuid(), None);
    }

    /// A lookup by UUID never hands another player's anger to the player
    /// `Who::Player` stands for: the host found again stays away while the
    /// suspect is a guest.
    #[test]
    fn a_player_found_by_uuid_does_not_take_another_players_anger() {
        let (alice, bob) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let mut a = AngerManagement::default();
        a.increase_player(Some(alice), 68);
        a.increase_player(Some(bob), 35);
        a.tick(|_| true, |uuid| (uuid == alice).then_some(Who::Player));
        assert_eq!(a.player_uuid(), Some(bob));
        assert_eq!(a.anger_of(Who::Player), 34);
        assert_eq!(a.unloaded().collect::<Vec<_>>(), vec![(alice, 67)]);
    }

    /// `increaseAnger` adds the anger kept under the player's UUID while it was
    /// away (`angerByUuid.removeInt`): one pair per player, never two.
    #[test]
    fn a_returning_players_kept_anger_is_added() {
        let bob = [5, 6, 7, 8];
        let mut a = AngerManagement::from_saved([(bob, 80)]);
        assert_eq!(a.increase_player(Some(bob), 35), 115);
        assert_eq!(a.unloaded().count(), 0);
        assert_eq!(a.player_uuid(), Some(bob));
    }

    /// `increaseAnger` caps the increase at 150 first and adds the kept anger
    /// after, uncapped: a saved 140 plus 35 is 175, nothing lost.
    #[test]
    fn kept_anger_is_added_after_the_cap() {
        let bob = [5, 6, 7, 8];
        let mut a = AngerManagement::from_saved([(bob, 140)]);
        assert_eq!(a.increase_player(Some(bob), 35), 175);
        assert_eq!(a.anger_of(Who::Player), 175);
        assert_eq!(a.active_anger(None), 175);
        assert_eq!(a.unloaded().count(), 0);
    }

    /// A player the world can't name is another entity: Alice's anger goes
    /// under her UUID when it can't be named, the anonymous anger is its own,
    /// and Alice coming back gets her kept anger, not the anonymous one.
    #[test]
    fn an_unnamed_player_is_another_suspect() {
        let alice = [1, 2, 3, 4];
        let mut a = AngerManagement::default();
        a.increase_player(Some(alice), 50);
        assert_eq!(a.increase_player(None, 20), 20);
        assert_eq!(a.player_uuid(), None);
        assert_eq!(a.unloaded().collect::<Vec<_>>(), vec![(alice, 50)]);
        assert_eq!(a.increase_player(Some(alice), 10), 60);
        assert_eq!(a.player_uuid(), Some(alice));
        assert_eq!(a.unloaded().count(), 0);
    }

    #[test]
    fn a_single_suspect_sets_the_highest_anger() {
        let mut a = AngerManagement::default();
        a.increase(Who::Mob(5), 44);
        assert_eq!(a.active_anger(None), 44);
        a.clear(Who::Mob(5));
        assert_eq!(a.active_anger(None), 0);
    }

    #[test]
    fn the_heart_beats_faster_when_angry() {
        assert_eq!(heart_beat_delay(0), 40);
        assert_eq!(heart_beat_delay(40), 25);
        assert_eq!(heart_beat_delay(80), 10);
        assert_eq!(heart_beat_delay(150), 10);
    }

    #[test]
    fn the_pose_codes_round_trip() {
        for p in [
            Pose::Standing,
            Pose::Emerging,
            Pose::Digging,
            Pose::Roaring,
            Pose::Sniffing,
        ] {
            assert_eq!(Pose::from_code(p.code()), p);
        }
    }

    #[test]
    fn hurt_checks_causing_and_direct_entities_not_damage_type() {
        use crate::health::{Attack, DirectEntity, TestLevel};
        use crate::mobs::{DamageKind, NamedDamage};
        use std::sync::Arc;

        let mut test_level = TestLevel::with_damage_tags(
            0,
            sunrise_entity_data::damage::test_generation(&[(
                "minecraft:mob_projectile",
                &[DamageTypeTag::IsProjectile],
            )]),
        );
        let warden = || {
            let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
            kind.id = "minecraft:warden".into();
            kind.species = Species::Warden;
            kind.max_health = 500.0;
            let mut m = Mob::new(Arc::new(kind), 0.0);
            let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
            register(&mut m);
            let synced = MobSyncedWork::for_mob(&m, None);
            (m, base, synced)
        };
        let mob_projectile = DamageKind::Named(NamedDamage::new("minecraft:mob_projectile"));

        // 1. Vary damage type with fixed same causing & direct entity: always recorded as direct.
        let same_mob = Attack {
            attacker: 5,
            direct: Some(5),
            direct_kind: Some(DirectEntity::Living),
            ..Default::default()
        };
        for kind in [
            mob_projectile,
            DamageKind::Arrow,
            DamageKind::Fireball,
            DamageKind::MobAttack,
            DamageKind::Generic,
        ] {
            let (mut m, mut base, mut synced) = warden();
            let source = Damage {
                kind,
                attacker: Some(Who::Mob(5)),
                from: None,
                direct: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            assert!(m.damage(
                &mut base,
                &mut synced,
                &mut test_level.level().attacked_by(&same_mob),
                1.0,
                source
            ));
            assert_eq!(
                m.extra.warden.as_ref().unwrap().hurt_by,
                [(Some(AttackTarget::new(Who::Mob(5), None)), true)],
                "same causing and direct entity must be direct for {kind:?}"
            );
        }

        // 2. Vary entities with fixed melee damage types: different direct & causing entities
        // (such as a projectile carrying a melee damage type) are recorded as indirect.
        let indirect_mob = Attack {
            attacker: 5,
            direct: Some(12),
            direct_kind: Some(DirectEntity::Arrow),
            ..Default::default()
        };
        let indirect_player = Attack {
            attacker: 7,
            direct: Some(12),
            direct_kind: Some(DirectEntity::Projectile),
            ..Default::default()
        };
        let mob = AttackTarget::new(Who::Mob(5), None);
        let player = AttackTarget::new(Who::Player, Some(7));
        for (attack, target, kind) in [
            (&indirect_mob, mob, DamageKind::MobAttack),
            (&indirect_mob, mob, DamageKind::Thorns),
            (&indirect_player, player, DamageKind::PlayerAttack),
            (&indirect_player, player, DamageKind::MaceSmash),
        ] {
            let (mut m, mut base, mut synced) = warden();
            let source = Damage {
                kind,
                attacker: Some(target.who),
                from: None,
                direct: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            assert!(m.damage(
                &mut base,
                &mut synced,
                &mut test_level.level().attacked_by(attack),
                1.0,
                source
            ));
            assert_eq!(
                m.extra.warden.as_ref().unwrap().hurt_by,
                [(Some(target), false)],
                "different causing and direct entity must be indirect for {kind:?}"
            );
        }

        // 3. Hurt cooldown rejection still runs Warden.hurtServer's reaction.
        let (mut m, mut base, mut synced) = warden();
        m.invulnerable = 20;
        m.last_hurt = 10.0;
        let before = synced.health();
        let source = Damage {
            kind: mob_projectile,
            attacker: Some(Who::Mob(5)),
            from: None,
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        };
        assert!(
            !m.damage(
                &mut base,
                &mut synced,
                &mut test_level.level().attacked_by(&same_mob),
                1.0,
                source
            ),
            "hit within hurt cooldown should return false"
        );
        assert_eq!(synced.health(), before);
        assert_eq!(
            m.extra.warden.as_ref().unwrap().hurt_by,
            [(Some(mob), true)],
            "Warden still reacts to a hit rejected on hurt cooldown"
        );
    }
}

#[cfg(test)]
mod digging_tests {
    use super::*;
    use crate::mobs::MobTypes;
    use std::sync::Arc;

    fn mob(kind: &str) -> Option<(Mob, EntityBase, MobSyncedWork)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            return None;
        }
        let data = MobTypes::load(&root).ok()?;
        let kind = Arc::new(data.types.get(kind)?.clone());
        let m = Mob::new(kind, 0.0);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 4.0, 0.0));
        let synced = MobSyncedWork::for_mob(&m, None);
        Some((m, base, synced))
    }

    /// `Warden.clientDiggingParticles` (#8614): while the emerging or digging
    /// animation is under 4500 ms the client wants 30 block particles a tick,
    /// so `client_tick` has to hand the event to the caller instead of
    /// dropping it.
    #[test]
    fn an_emerging_warden_hands_its_digging_particles_back() {
        let Some((mut m, mut base, synced)) = mob("minecraft:warden") else {
            return;
        };
        let mut out = Vec::new();
        // The client moves the age on before it ticks (`tickCount++`), so a
        // warden's first client tick is never at age 0, a heartbeat tick.
        base.tick_count += 1;
        client_tick(&mut m, &base, synced.read(), &mut out);
        assert!(out.is_empty(), "a standing warden digs nothing: {out:?}");

        set_pose(&mut m, &base, Pose::Emerging);
        client_tick(&mut m, &base, synced.read(), &mut out);
        assert!(
            out.iter()
                .any(|e| matches!(e, MobEvent::DigParticles { .. })),
            "an emerging warden digs: {out:?}"
        );

        // Past 4500 ms the animation has played out.
        base.tick_count += 20 * 5;
        out.clear();
        client_tick(&mut m, &base, synced.read(), &mut out);
        assert!(
            !out.iter()
                .any(|e| matches!(e, MobEvent::DigParticles { .. })),
            "the animation is over: {out:?}"
        );
    }
}

#[cfg(test)]
mod warden_target_tests;
