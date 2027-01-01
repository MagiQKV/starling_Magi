//! Server-side sculk and game-event simulation: dispatching events to sculk
//! sensors, shriekers and wardens (`GameEventDispatcher`), the vibration
//! ticker, redstone output, resonance, shrieks, warden summoning, and catalysts.
use super::Result;
use crate::game::server_side::respawn_scope::ActorLock;
use mod_api::{__private::entity_types as vt, EntityId, PositionSource};
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_game_data::who::EventSource;
use sunrise_gameplay_common::game::commands_common::entity_uuid_of;
use sunrise_gameplay_common::game::journal_level_effects::DeferredGameEventPlayer;
use sunrise_gameplay_common::game::remote::dry_level::DryLevelGameExt1 as _;
use sunrise_sim::store::{
    base::BaseFlags, entity_store::FamilyBody, key::EntityKey, occupant::ServerOccupant,
};
use sunrise_world::registry::BlockStateId;
use {
    sunrise_level::containers::BlockEntity, sunrise_level::fast_hash::FxHashMap,
    sunrise_level::fast_hash::FxHashSet, sunrise_level::particle_options::ParticleType,
    sunrise_level::sculk, sunrise_level::sculk::Context, sunrise_level::sculk::Info,
    sunrise_level::sculk::SculkEntity, sunrise_level::sculk::SculkKind,
    sunrise_level::sculk::WardenSpawnTracker, sunrise_sim::mobs::Mob,
    sunrise_sim::mobs::MovementEmission as Steps, sunrise_sim::mobs::Species,
    sunrise_sim::mobs::Who, sunrise_sim::mobs::allay, sunrise_sim::mobs::warden,
};

#[cfg(any(test, feature = "test-support"))]
#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay_common::game::side_ops::events::{
    TEST_POSTED_EVENT_ORDER, TEST_POSTED_EVENTS,
};

#[cfg(test)]
thread_local! {
    static GAME_EVENT_FAULT: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
struct GameEventFaultGuard;

#[cfg(test)]
impl GameEventFaultGuard {
    fn arm(payload: &'static str) -> Self {
        GAME_EVENT_FAULT.set(Some(payload));
        Self
    }
}

#[cfg(test)]
impl Drop for GameEventFaultGuard {
    fn drop(&mut self) {
        GAME_EVENT_FAULT.set(None);
    }
}

/// The player behind an event, resolved once at capture from the installed actor.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct PlayerSource {
    pub lock: crate::game::server_side::respawn_scope::ActorLock,
    pub facts: SourceFacts,
}

pub(in crate::game) use sunrise_gameplay_common::game::journal_level_effects::SourceFacts;

impl PlayerSource {
    /// The owned form a deferred event carries: the lock's record and body, and the facts as captured.
    pub(in crate::game) fn deferred(self) -> DeferredGameEventPlayer {
        DeferredGameEventPlayer {
            key: self.lock.key,
            body: self.lock.body,
            facts: self.facts,
        }
    }
}

/// A standing entry: a mob's live row, read when `sculk_stand_on` reaches it, or a player's captured source.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) enum Standing {
    Mob { id: u32, key: EntityKey },
    Player(PlayerSource),
}

/// The live entity `id` names in this level, exact while its slot generation holds.
fn entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .directory()
        .by_id(EntityId::new(id)?)?
        .entity_key()
}

/// The live mob `id` names in this level.
fn mob_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    entity_key(lp, id).filter(|&key| lp.common.lv.bodies.mobs.contains(key))
}

/// Whether another entity rides the mob `id`.
fn mob_has_rider(lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
    mob_key(lp, id).is_some_and(|key| {
        lp.common
            .lv
            .store
            .riding()
            .has_passengers(ServerOccupant::Entity(key))
    })
}

/// The wire id of an entity occupant of this level.
fn occupant_id(lp: &crate::game::server_side::ServerTurn, at: ServerOccupant) -> Option<u32> {
    Some(lp.common.lv.store.base(at.entity_key()?)?.id.get())
}

/// The wardens and allays of this level, the mobs that hear game events, in store order.
fn listener_keys(lp: &crate::game::server_side::ServerTurn, out: &mut Vec<EntityKey>) {
    let view = lp.common.lv.store.view();
    out.extend(
        view.iter_bases()
            .filter(|(_, base)| matches!(base.kind, vt::WARDEN | vt::ALLAY))
            .map(|(key, _)| key),
    );
}

impl crate::game::ServerGame<'_> {
    /// The installed actor as an event source; `None` on the client role or with no body installed.
    pub(in crate::game) fn capture_player_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<PlayerSource> {
        if self.common.options.execution_role.is_client() {
            return None;
        }
        let body = lp.common.pl.player.as_ref()?;
        let (key, guard) = self.acting_record(lp)?;
        let uuid = self.acting_source_uuid()?;
        Some(PlayerSource {
            lock: crate::game::server_side::respawn_scope::ActorLock { key, body: guard },
            facts: SourceFacts {
                entity_id: body.entity_id,
                uuid,
                at: [body.position.x, body.position.y, body.position.z],
                dead: lp.pl.death.dead || body.health.dead_or_dying(),
            },
        })
    }

    /// The installed actor's saved UUID: the acting guest's, else the console's.
    fn acting_source_uuid(&self) -> Option<[i32; 4]> {
        match self.server.players.actor_uuid() {
            Some(uuid) => Some(sunrise_sim::lan::playerdata::uuid_ints(uuid)),
            None => self.common.level.player_uuid,
        }
    }

    /// `key`'s source facts re-read from its record's body now, wherever the record is.
    fn source_facts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::lan::PlayerKey,
    ) -> Option<SourceFacts> {
        let view = self.view_player(lp, key).ok()?;
        let body = view.body();
        let motion = body.body.motion()?;
        let uuid = match key {
            sunrise_sim::lan::PlayerKey::CONSOLE => self.common.level.player_uuid?,
            key => sunrise_sim::lan::playerdata::uuid_ints(self.server.players.identity(key)?.uuid),
        };
        Some(SourceFacts {
            entity_id: motion.entity_id,
            uuid,
            at: [motion.position.x, motion.position.y, motion.position.z],
            dead: body.death.dead || motion.health.dead_or_dying(),
        })
    }
}

/// Applies a resolved live player source to `ctx`, or strips source identity and `player` when absent or dead.
fn apply_player_source(
    ctx: Context,
    resolved: Option<PlayerSource>,
) -> (Context, Option<ActorLock>) {
    match resolved {
        Some(source) => {
            let lock = source.lock;
            (with_player_uuids(ctx, &source), Some(lock))
        }
        None => (
            Context {
                source: None,
                source_uuid: None,
                player: false,
                targetable: false,
                ..ctx
            },
            None,
        ),
    }
}

/// `ctx` with the saved UUIDs its `Who::Player` source and owner name, taken from `source`.
fn with_player_uuids(mut ctx: Context, source: &PlayerSource) -> Context {
    if ctx.source.and_then(EventSource::actor) == Some(Who::Player) {
        ctx.source_uuid = Some(source.facts.uuid);
    }
    if ctx.owner == Some(Who::Player) {
        ctx.owner_uuid = Some(source.facts.uuid);
    }
    ctx
}

/// The sculk block kinds by state id, built once.
#[derive(Default)]
pub(in crate::game) struct Tables {
    pub(in crate::game) built: bool,
    /// 0 none, 1 sensor, 2 calibrated sensor, 3 shrieker, 4 catalyst.
    pub(in crate::game) kinds: Vec<u8>,
    pub(in crate::game) occludes: Vec<bool>,
    pub(in crate::game) dampens: Vec<bool>,
    pub(in crate::game) resonator: Vec<bool>,
    /// The `minecraft:climbable` tag, and the two redstone ores: read for
    /// every mob on every tick.
    pub(in crate::game) climbable: Vec<bool>,
    pub(in crate::game) redstone_ore: Vec<bool>,
}
/// Per-level sculk state exchanged on level swap.
#[derive(Default)]
pub struct SculkLevelState {
    /// The sculk block entities in the order they were added.
    pub(in crate::game) index: Index,
    pub known: FxHashSet<(i32, i32)>, // LOOKUP
    /// The chunk map's membership revision `known` was taken at.
    pub known_revision: Option<u64>,
    /// Items that have fallen since last touching the ground or water.
    pub(in crate::game) falling_items: FxHashSet<u32>, // LOOKUP
    /// The vehicle each rider had last tick and where it stood.
    pub(in crate::game) mounts: FxHashMap<Who, (u32, [f64; 3])>, // LOOKUP
    pub damaged: FxHashMap<u32, i64>, // LOOKUP
    pub(in crate::game) ticks: u32,
    /// Which sections may hold a redstone ore, for the tick and block revisions it was read at.
    pub(in crate::game) ore_sections: OreSections,
}

/// The per-section redstone-ore palette guard of `step_on_redstone_ore`.
#[derive(Default)]
pub(in crate::game) struct OreSections {
    /// The sculk tick, block write revision and chunk membership revision `may_hold` answers for.
    stamp: (u32, u64, u64),
    may_hold: FxHashMap<(i32, i32, i32), bool>, // LOOKUP
}

/// Reusable scratch buffers for the sculk block tick.
#[derive(Default)]
pub(in crate::game) struct SculkScratch {
    ticking_chunks: FxHashMap<(i32, i32), bool>, // LOOKUP
    due_sculk: Vec<(u64, (i32, i32, i32), bool)>,
    idle_sculk: Vec<(i32, i32, i32)>,
}

#[derive(Default)]
pub struct SculkState {
    /// The player's warning level toward a warden.
    pub tracker: WardenSpawnTracker,
    pub(in crate::game) tables: Tables,
    /// Published mob slot lookup while `tick_mob_sculk_events` runs.
    pub(in crate::game) active: Option<MobSlots>,
    /// Recyclable buffers for `active`, kept separate from the published scope.
    pub(in crate::game) pool: MobSlots,
    pub(in crate::game) present_scratch: FxHashSet<u32>, // LOOKUP
    pub(in crate::game) ore_items_scratch: Vec<[f64; 3]>,
    pub(in crate::game) mob_snapshot_scratch: Vec<MobSculkSnapshot>,
    pub(in crate::game) standing_scratch: Vec<Standing>,
    /// Who causes the block changes being processed (the player's actions).
    pub actor: Option<Who>,
    pub tracker_loaded: bool,
    /// Recyclable buffer for the listener keys of an event posted outside the mobs' own events.
    pub(in crate::game) listeners: Vec<EntityKey>,
    pub(in crate::game) scratch: SculkScratch,
}

/// How far from a warden's or an allay's feet an event may be heard: their
/// listeners reach 16 blocks from the eye's block (`warden::listen`,
/// `allay::listen`), the eye stands under 3 blocks up, and flooring to blocks
/// adds under 2. Past this they do nothing with it.
pub(in crate::game) const LISTENING_MOB_REACH: f64 = 24.0;

pub(in crate::game) fn dist_sqr_f(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum()
}

/// Snapshot of one alive mob for `tick_mob_sculk_events`.
#[derive(Clone, Copy)]
pub(in crate::game) struct MobSculkSnapshot {
    id: u32,
    at: [f64; 3],
    on_ground: bool,
    in_water: bool,
    species: Species,
    damaged: Option<i64>,
    vehicle: Option<u32>,
    age: u32,
    resting: bool,
}

/// The mobs that listen while the mobs' events are posted.
#[derive(Default)]
pub(in crate::game) struct MobSlots {
    /// The wardens and allays, in store order.
    pub(in crate::game) listeners: Vec<EntityKey>,
    /// `Game::next_entity` when they were taken: unchanged, no mob joined.
    pub(in crate::game) next_entity: u32,
}

impl MobSlots {
    fn clear(&mut self) {
        self.listeners.clear();
        self.next_entity = 0;
    }
}

impl SculkState {
    /// A state and its level half, both empty.
    pub(in crate::game) fn with_level() -> (Self, SculkLevelState) {
        (Self::default(), SculkLevelState::default())
    }
}
/// An insertion-ordered set of block positions (`Level.blockEntityTickers`
/// keeps the order block entities were added in).
#[derive(Default)]
pub struct Index {
    pub(in crate::game) order: Vec<(i32, i32, i32)>,
    /// Position -> insertion rank (`next` at insert time) for O(1) membership and ordering.
    pub(in crate::game) set: FxHashMap<(i32, i32, i32), u64>, // LOOKUP
    /// The positions by 32-block cell, each with its rank: ranks only grow,
    /// so sorting by them gives `order`'s order. Every mob's step posts a
    /// game event, and the listeners near it are read from at most eight
    /// cells instead of the whole level's.
    pub(in crate::game) cells: FxHashMap<(i32, i32, i32), Vec<(u64, (i32, i32, i32))>>, // LOOKUP
    pub(in crate::game) next: u64,
}
/// Checks each queued dropped-item's support block right before handling so earlier neighbor writes apply.
fn step_dropped_item_contacts<S>(
    state: &mut S,
    positions: &mut Vec<[f64; 3]>,
    mut is_redstone_ore: impl FnMut(&mut S, [i32; 3]) -> bool,
    mut attack: impl FnMut(&mut S, [i32; 3]),
) {
    for at in positions.drain(..) {
        let pos = [
            at[0].floor() as i32,
            (at[1] - 0.2).floor() as i32,
            at[2].floor() as i32,
        ];
        if is_redstone_ore(state, pos) {
            attack(state, pos);
        }
    }
}

/// Collects active sculk block entities due this tick, sorted by `Index` insertion rank.
fn collect_due_sculk(
    index: &Index,
    entities: &sunrise_level::block_entities::BlockEntities,
    pending: &FxHashSet<(i32, i32)>, // LOOKUP
    mut ticks: impl FnMut(i32, i32) -> bool,
    due: &mut Vec<(u64, (i32, i32, i32), bool)>,
    idle: &mut Vec<(i32, i32, i32)>,
) {
    due.clear();
    idle.clear();
    for &key in entities.active_sculk() {
        let Some(rank) = index.rank_of(&key) else {
            continue;
        };
        if matches!(entities.get(&key), Some(BlockEntity::Sculk(e)) if e.idle()) {
            idle.push(key);
            continue;
        }
        let (cx, cz) = (key.0 >> 4, key.2 >> 4);
        // `LevelChunk.isTicking`: its own chunk's entities loaded too.
        if !ticks(cx, cz) || pending.contains(&(cx, cz)) {
            continue;
        }
        let adjacent = (-1..=1).all(|dx| (-1..=1).all(|dz| ticks(cx + dx, cz + dz)));
        due.push((rank, key, adjacent));
    }
    due.sort_unstable_by_key(|&(rank, _, _)| rank);
}

pub(in crate::game::server_side) fn index_cell(key: (i32, i32, i32)) -> (i32, i32, i32) {
    (key.0 >> 5, key.1 >> 5, key.2 >> 5)
}
impl Index {
    pub(in crate::game::server_side) fn insert(&mut self, key: (i32, i32, i32)) {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.set.entry(key) {
            let rank = self.next;
            self.next += 1;
            slot.insert(rank);
            self.order.push(key);
            self.cells
                .entry(index_cell(key))
                .or_default()
                .push((rank, key));
        }
    }
    pub(in crate::game::server_side) fn remove(&mut self, key: &(i32, i32, i32)) {
        if self.set.remove(key).is_some() {
            self.order.retain(|k| k != key);
            let cell = index_cell(*key);
            if let Some(list) = self.cells.get_mut(&cell) {
                list.retain(|(_, k)| k != key);
                if list.is_empty() {
                    self.cells.remove(&cell);
                }
            }
        }
    }
    /// The positions whose `dist_sqr` to `at` is at most `radius` squared,
    /// in `order`'s order: what filtering `iter` gives.
    pub(in crate::game) fn within(&self, at: [i32; 3], radius: i32) -> Vec<(i32, i32, i32)> {
        if self.cells.is_empty() {
            return Vec::new();
        }
        let limit = i64::from(radius * radius);
        let span = |v: i32| {
            let cell = |w: i64| (w >> 5).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            cell(i64::from(v) - i64::from(radius))..=cell(i64::from(v) + i64::from(radius))
        };
        let mut found: Vec<(u64, (i32, i32, i32))> = Vec::new();
        for x in span(at[0]) {
            for y in span(at[1]) {
                for z in span(at[2]) {
                    if let Some(list) = self.cells.get(&(x, y, z)) {
                        found.extend(list.iter().filter(|(_, k)| dist_sqr(at, *k) <= limit));
                    }
                }
            }
        }
        found.sort_unstable_by_key(|(rank, _)| *rank);
        found.into_iter().map(|(_, k)| k).collect()
    }
    pub(in crate::game::server_side) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub(in crate::game::server_side) fn contains(&self, key: &(i32, i32, i32)) -> bool {
        self.set.contains_key(key)
    }
    pub(in crate::game::server_side) fn rank_of(&self, key: &(i32, i32, i32)) -> Option<u64> {
        self.set.get(key).copied()
    }
    pub(in crate::game) fn iter(&self) -> impl Iterator<Item = &(i32, i32, i32)> {
        self.order.iter()
    }
    pub(in crate::game::server_side) fn retain(
        &mut self,
        mut keep: impl FnMut(&(i32, i32, i32)) -> bool,
    ) {
        self.order.retain(|k| keep(k));
        // ORDER-FREE: `keep` decides each position alone; `order` holds the order.
        self.set.retain(|k, _| keep(k));
        // ORDER-FREE: `keep` decides each position alone; ranks hold the order.
        self.cells.retain(|_, list| {
            list.retain(|(_, k)| keep(k));
            !list.is_empty()
        });
    }
}
pub(in crate::game) const KIND_SENSOR: u8 = 1;
pub(in crate::game) const KIND_CALIBRATED: u8 = 2;
pub(in crate::game) const KIND_SHRIEKER: u8 = 3;
pub(in crate::game) const KIND_CATALYST: u8 = 4;

pub(in crate::game::server_side) fn center(p: (i32, i32, i32)) -> [f64; 3] {
    [
        f64::from(p.0) + 0.5,
        f64::from(p.1) + 0.5,
        f64::from(p.2) + 0.5,
    ]
}
pub(in crate::game) fn block_of(p: [f64; 3]) -> [i32; 3] {
    [
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    ]
}
pub(in crate::game::server_side) fn dist_sqr(a: [i32; 3], b: (i32, i32, i32)) -> i64 {
    let d = |x: i32, y: i32| i64::from(x) - i64::from(y);
    d(a[0], b.0).pow(2) + d(a[1], b.1).pow(2) + d(a[2], b.2).pow(2)
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn server_post_block_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [i32; 3],
        actor: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        self.post_block_game_event(lp, event, pos, actor, state);
    }

    #[allow(dead_code)]
    pub(in crate::game) fn server_post_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
    ) {
        self.post_game_event(lp, event, pos, ctx);
    }

    pub(in crate::game) fn server_sculk_actor(&self) -> Option<Who> {
        self.server.sculk.actor
    }

    /// `Entity.gameEvent(event, attributedTo)` at `at`, attributed to `source`
    /// (a LAN guest posts as that player), else to the entity itself.
    pub(in crate::game) fn entity_event_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        use super::commands::Target;
        if let Some(Target::Guest(conn)) = source {
            if self.server.players.actor_conn() == Some(conn) {
                let ctx = self.player_context(lp, None);
                self.post_game_event(lp, event, at, ctx);
                return;
            }
            let posted = self
                .as_player(lp, conn, |g, lp| {
                    let ctx = g.player_context(lp, None);
                    g.post_game_event(lp, event, at, ctx);
                })
                .is_some();
            if posted {
                return;
            }
        }
        let mut ctx = match source {
            Some(Target::Player) => self.player_context(lp, None),
            Some(Target::Mob(id)) => self.mob_context(lp, id, None),
            Some(target) => self
                .network_entity_id(lp, target)
                .map(|id| self.entity_event_context(lp, id as u32, None))
                .unwrap_or_default(),
            None => Context::default(),
        };
        // A stand is living, but Warden.canTargetEntity explicitly excludes it.
        ctx.living |= matches!(source, Some(Target::Stand(_)));
        self.post_game_event(lp, event, at, ctx);
    }
    /// `GameEvent.Context.of(entity, state)` for a non-living entity.
    pub(in crate::game) fn entity_event_context(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        state: Option<BlockStateId>,
    ) -> Context {
        let dampens = entity_key(lp, id)
            .and_then(|key| lp.common.lv.bodies.items.get(key))
            .map(|item| &item.stack)
            .is_some_and(|stack| {
                world_items!(self)
                    .item_tags
                    .get("minecraft:dampens_vibrations")
                    .is_some_and(|tag| tag.contains(stack.item.as_ref()))
            });
        Context {
            source: Some(EventSource::Entity(id)),
            source_uuid: entity_uuid_of(&lp.common.lv.store, id),
            affected_state: state,
            dampening_state: self.state_dampens(state),
            dampens,
            ..Context::default()
        }
    }
    /// `GameEvent.Context.of(player, state)`.
    pub(in crate::game) fn player_context(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: Option<BlockStateId>,
    ) -> Context {
        let (dead, creative) = lp.common.pl.player.as_ref().map_or((true, true), |p| {
            (p.health.dead_or_dying(), lp.common.pl.creative)
        });
        Context {
            source: Some(Who::Player.into()),
            owner: None,
            affected_state: state,
            source_uuid: self.acting_source_uuid(),
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: self.common.spectator(&lp.common),
            stepping_carefully: self.server_acting_sneak(lp),
            dampens: false,
            targetable: !dead && !creative && !self.common.spectator(&lp.common),
            living: true,
            player: true,
        }
    }
    /// `Level.gameEvent`: tell the listeners within reach.
    pub fn post_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
    ) {
        self.post_recorded_game_event(lp, event, pos, ctx, None, None);
    }
    /// A game event queued earlier posts with the hook cause it had when queued; its `Player` source resolves by the exact captured lock in this level, acting, suspended or parked, and is absent (no source, UUID or player) once that body is gone, dead or elsewhere; the listeners get the resolved record, never the installed actor.
    pub(in crate::game) fn post_deferred_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
        cause: Option<u32>,
        player: Option<DeferredGameEventPlayer>,
    ) {
        use sunrise_gameplay_common::game::transactions::LevelKey;
        let (ctx, source_lock) = match player {
            Some(player) => {
                let lock = ActorLock {
                    key: player.key,
                    body: player.body,
                };
                let here = LevelKey::of(&lp.common.lv);
                apply_player_source(ctx, self.resolve_live_player_source(lp, lock, here))
            }
            None => (ctx, None),
        };
        self.post_recorded_game_event(lp, event, pos, ctx, Some(cause), source_lock);
    }
    /// Resolves `lock` only while that exact body is still live in `here` (matching guard, same level, and not dead or dying).
    fn resolve_live_player_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        lock: ActorLock,
        here: sunrise_gameplay_common::game::transactions::LevelKey,
    ) -> Option<PlayerSource> {
        if !self.lock_in_level(lp, lock, here) {
            return None;
        }
        let facts = self.source_facts(lp, lock.key)?;
        (!facts.dead).then_some(PlayerSource { lock, facts })
    }
    /// Whether `lock`'s body is still its record's current one, placed in the level `here`.
    fn lock_in_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        lock: ActorLock,
        here: sunrise_gameplay_common::game::transactions::LevelKey,
    ) -> bool {
        self.resolve_lock_target(lp, lock)
            .is_ok_and(|target| target.live.is_some_and(|body| body.level == here))
    }
    /// The hook cause of `ctx` as it stands now: a `Player` source is the acting player.
    pub(in crate::game) fn game_event_cause(
        actor_entity: Option<u32>,
        ctx: &Context,
    ) -> Option<u32> {
        event_cause(ctx.source, actor_entity)
    }
    fn post_recorded_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
        frozen_cause: Option<Option<u32>>,
        source: Option<ActorLock>,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        TEST_POSTED_EVENTS.with(|events| {
            if let Some(events) = events.borrow_mut().as_mut() {
                events.push((event, pos, ctx.source.and_then(|source| source.actor())));
            }
        });
        #[cfg(any(test, feature = "test-support"))]
        TEST_POSTED_EVENT_ORDER.with(|order| {
            if let Some(order) = order.borrow_mut().as_mut() {
                order.push((
                    event,
                    ctx.source.and_then(|source| source.actor()),
                    lp.lv.lan_queues.entity_events.len(),
                    if self.common.is_logical_server() {
                        self.server.pending_sounds.len()
                    } else {
                        0
                    },
                ));
            }
        });
        #[cfg(any(test, feature = "test-support"))]
        item_use_event_fixture::record_event(
            event,
            pos,
            ctx.source.and_then(|source| source.actor()),
        );
        self.post_game_event_caused(lp, event, pos, frozen_cause, source, |_, _lp| ctx);
    }
    /// [`Self::post_game_event`] with the context worked out only when some
    /// listener may hear the event (`GameEventDispatcher.post` visits only the
    /// listeners registered in the sections around it): most of a server's
    /// mobs are near none. A subscribed mod hook still hears every event first.
    pub(in crate::game) fn post_game_event_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        make_ctx: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn) -> Context,
    ) {
        self.post_game_event_caused(lp, event, pos, None, None, make_ctx);
    }
    /// `frozen_cause` is the hook cause fixed when the event was queued; `None` derives it from the context now. `source` is the exact record and body a replayed `Player` source resolved to, revalidated in this level after the game-event hook and before any listener hears it; `None` is the installed actor.
    fn post_game_event_caused(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [f64; 3],
        frozen_cause: Option<Option<u32>>,
        source: Option<ActorLock>,
        mut make_ctx: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn) -> Context,
    ) {
        let here = source
            .map(|_| sunrise_gameplay_common::game::transactions::LevelKey::of(&lp.common.lv));
        super::dispense_fixture::record(|| {
            format!(
                "G {},{},{} {event}",
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32
            )
        });
        debug_assert!(
            self.is_logical_server(),
            "post_game_event_with called on Client role"
        );
        let ctx = if mod_api::__private::listened(mod_api::HookId::VanillaGameEvent) {
            let ctx = make_ctx(self, lp);
            let actor_entity = self.server.players.actor_entity();
            let cause = frozen_cause.unwrap_or_else(|| Self::game_event_cause(actor_entity, &ctx));
            let mut cancel = false;
            #[cfg(test)]
            if let Some(payload) = GAME_EVENT_FAULT.take() {
                std::panic::panic_any(payload);
            }
            self.native_vanilla_game_event(
                lp,
                lp.common.lv.dim().id(),
                event,
                pos,
                cause,
                ctx.affected_state,
                &mut cancel,
            );
            if cancel {
                return;
            }
            Some(ctx)
        } else {
            None
        };
        if !self.server.sculk.tables.built {
            return;
        }
        let at = block_of(pos);
        let radius = sculk::notification_radius(event).min(16);
        let near = lp.lv.sculk.index.within(at, radius);
        // The listeners that may hear it, while those taken for the mobs' events hold; else a store walk finds them.
        let mobs = self.server.sculk.active.as_ref().and_then(|s| {
            let mut near = Vec::new();
            for &key in &s.listeners {
                let Some(base) = lp.common.lv.store.base(key) else {
                    continue;
                };
                // A mod's game-event listener may have moved it since the listeners were taken.
                let at = base.position();
                let d = dist_sqr_f([at.x, at.y, at.z], pos);
                if d.is_nan() || d <= LISTENING_MOB_REACH * LISTENING_MOB_REACH {
                    near.push(key);
                }
            }
            (s.next_entity == self.server.next_entity).then_some(near)
        });
        if near.is_empty() && mobs.as_ref().is_some_and(Vec::is_empty) {
            return;
        }
        let ctx = ctx.unwrap_or_else(|| make_ctx(self, lp));
        let (ctx, source) = match source.zip(here) {
            Some((lock, here)) => {
                apply_player_source(ctx, self.resolve_live_player_source(lp, lock, here))
            }
            None => (ctx, None),
        };
        let ctx = self.with_vibration_uuids(lp, ctx);
        for key in near {
            self.sculk_listen(lp, key, event, pos, &ctx, source);
        }
        match mobs {
            Some(mobs) => {
                for key in mobs {
                    self.mob_listen(lp, key, event, pos, &ctx, source);
                }
            }
            None => {
                // Taken: an event a listener posts while it hears this one walks the store itself.
                let mut keys = std::mem::take(&mut self.server.sculk.listeners);
                keys.clear();
                listener_keys(lp, &mut keys);
                for &key in &keys {
                    self.mob_listen(lp, key, event, pos, &ctx, source);
                }
                keys.clear();
                self.server.sculk.listeners = keys;
            }
        }
    }
    /// A projectile's own event (`gameEvent(event)`, `Context.of(this, state)`):
    /// its owner as the projectile's owner, `state` the affected state. A
    /// guest's projectile posts as theirs, or with no owner once they have left
    /// (`Projectile.getOwner`), as its shot does.
    pub(in crate::game) fn projectile_own_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
        state: Option<BlockStateId>,
    ) {
        if let Some(conn) =
            guest.filter(|conn| owner.is_some() && self.server.players.actor_conn() != Some(*conn))
        {
            let posted = self
                .as_player(lp, conn, |g, lp| {
                    g.projectile_own_event(lp, event, owner, None, at, state);
                })
                .is_some();
            if !posted {
                self.projectile_own_event(lp, event, None, None, at, state);
            }
            return;
        }
        let mut ctx = Context {
            dampening_state: self.state_dampens(state),
            ..Context::default()
        };
        ctx.owner = owner;
        ctx.player = owner == Some(Who::Player) || self.rides_player(lp, owner);
        self.post_game_event(lp, event, at, ctx);
    }
    /// Events from entities moving, getting hurt and dying, derived from what
    /// changed this tick.
    pub(in crate::game) fn tick_entity_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.tick_player_sculk_events(lp);
        self.tick_mob_sculk_events(lp);
        if !lp.lv.sculk.falling_items.is_empty() {
            let mut present = std::mem::take(&mut self.server.sculk.present_scratch);
            present.clear();
            let view = lp.common.lv.store.view();
            present.extend(
                view.iter_bases()
                    .filter(|(key, _)| matches!(view.body(*key), Some(FamilyBody::Item(_))))
                    .map(|(_, base)| base.id.get()),
            );
            // ORDER-FREE: set membership prune against present item entity ids.
            lp.lv.sculk.falling_items.retain(|id| present.contains(id));
            present.clear();
            self.server.sculk.present_scratch = present;
        }
        // Dropped items are entities too: Entity.applyEffectsFromBlocks, from
        // ItemEntity.tick, so only for the items in entity-ticking chunks.
        let ticking = self.entity_ticking_area(lp);
        let mut items = std::mem::take(&mut self.server.sculk.ore_items_scratch);
        items.clear();
        let view = lp.common.lv.store.view();
        items.extend(
            view.iter_bases()
                .filter(|(key, base)| {
                    matches!(view.body(*key), Some(FamilyBody::Item(_)))
                        && base.flags.contains(BaseFlags::ON_GROUND)
                        && ticking(
                            base.position().x.floor() as i32,
                            base.position().z.floor() as i32,
                        )
                })
                .map(|(_, base)| {
                    let at = base.position();
                    [at.x, at.y, at.z]
                }),
        );
        if !items.is_empty() {
            self.sculk_prepare(lp);
            step_dropped_item_contacts(
                &mut (&mut *self, &mut *lp),
                &mut items,
                |(game, lp), pos| {
                    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                    game.section_may_hold_redstone_ore(lp, pos)
                        && game.state_is(&game.server.sculk.tables.redstone_ore, state)
                },
                |(game, lp), pos| {
                    let _ = game.attack_block(lp, pos);
                },
            );
        }
        self.server.sculk.ore_items_scratch = items;
    }
    pub(in crate::game::server_side) fn with_mob_sculk_slots<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        let prev_active = self.server.sculk.active.take();
        let mut slots = std::mem::take(&mut self.server.sculk.pool);
        slots.clear();
        listener_keys(lp, &mut slots.listeners);
        slots.next_entity = self.server.next_entity;
        self.server.sculk.active = Some(slots);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(self, lp)));
        if let Some(mut finished) = self.server.sculk.active.take() {
            finished.clear();
            self.server.sculk.pool = finished;
        }
        self.server.sculk.active = prev_active;
        match result {
            Ok(out) => out,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    pub fn tick_mob_sculk_events(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let mut snapshot = std::mem::take(&mut self.server.sculk.mob_snapshot_scratch);
        snapshot.clear();
        let view = lp.common.lv.store.view();
        for (key, base) in view.iter_bases() {
            let Some(m) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                .filter(|synced| synced.alive())
                .and_then(|_| lp.common.lv.bodies.mobs.get(key))
            else {
                continue;
            };
            let at = base.position();
            snapshot.push(MobSculkSnapshot {
                id: base.id.get(),
                at: [at.x, at.y, at.z],
                on_ground: base.flags.contains(BaseFlags::ON_GROUND),
                in_water: base.flags.contains(BaseFlags::IN_WATER),
                species: m.species(),
                damaged: m.last_damage.map(|(_, t)| t),
                vehicle: view
                    .riding()
                    .vehicle_of(ServerOccupant::Entity(key))
                    .and_then(|vehicle| occupant_id(lp, vehicle)),
                age: base.tick_count,
                resting: m.species() == Species::Bat && sunrise_sim::mobs::bat::resting(m),
            });
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_mob_sculk_slots(lp, |game, lp| {
                // Tick-scoped mob motion and ore checks only apply to ticking mobs.
                let ticking = game.entity_ticking_area(lp);
                for entry in &snapshot {
                    let MobSculkSnapshot {
                        id,
                        at,
                        on_ground,
                        in_water,
                        species,
                        damaged,
                        vehicle,
                        age,
                        resting,
                    } = *entry;
                    let ticked = mob_key(lp, id)
                        .is_some_and(|key| lp.lv.was_ticked(&lp.common.lv.bodies, key))
                        || ticking(at[0].floor() as i32, at[2].floor() as i32);
                    if on_ground && ticked {
                        game.step_on_redstone_ore(lp, at, false);
                    }
                    // A mob first seen already riding raised its event when it spawned.
                    let seen = mob_key(lp, id)
                        .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                        .is_some_and(|m| m.movement_emission.is_some());
                    game.mount_events(lp, Who::Mob(id), vehicle, seen);
                    let emits = !matches!(species, Species::Shulker);
                    if emits && !ticked {
                        // Track non-ticking mob placement without emitting walk steps.
                        if let Some(slot) = game.motion_steps_mut(lp, Who::Mob(id)) {
                            let entry = slot.get_or_insert(Steps {
                                move_dist: 0.0,
                                next_step: 1.0,
                                last: at,
                                on_ground,
                                in_water,
                            });
                            entry.last = at;
                            entry.on_ground = on_ground;
                            entry.in_water = in_water;
                        }
                    } else if emits {
                        let warden = species == Species::Warden;
                        game.entity_motion_events(
                            lp,
                            Who::Mob(id),
                            at,
                            on_ground,
                            in_water,
                            false,
                            false,
                            warden,
                        );
                        // Flapping mobs emit flap events only when above air.
                        if flaps(species, resting, on_ground, age) {
                            let below = lp.common.lv.world.block(
                                at[0].floor() as i32,
                                (at[1] - 1.0e-5).floor() as i32,
                                at[2].floor() as i32,
                            );
                            if game.common.res.facts().is_air(below) {
                                game.post_entity_event(lp, "minecraft:flap", Who::Mob(id));
                            }
                        }
                    }
                    if let Some(t) = damaged
                        && lp.lv.sculk.damaged.get(&id) != Some(&t)
                    {
                        lp.lv.sculk.damaged.insert(id, t);
                        game.post_entity_event(lp, "minecraft:entity_damage", Who::Mob(id));
                    }
                }
            });
        }));
        snapshot.clear();
        self.server.sculk.mob_snapshot_scratch = snapshot;
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
        if !lp.lv.sculk.damaged.is_empty() || !lp.lv.sculk.mounts.is_empty() {
            let mut alive = std::mem::take(&mut self.server.sculk.present_scratch);
            alive.clear();
            let view = lp.common.lv.store.view();
            alive.extend(
                view.iter_bases()
                    .filter(|(key, _)| lp.common.lv.bodies.mobs.contains(*key))
                    .map(|(_, base)| base.id.get()),
            );
            // ORDER-FREE: drops the entries of gone mobs, each decided alone.
            lp.lv.sculk.damaged.retain(|id, _| alive.contains(id));
            // ORDER-FREE: drops the entries of gone mobs, each decided alone.
            lp.lv.sculk.mounts.retain(|who, _| match who {
                Who::Player => false,
                Who::Mob(id) => alive.contains(id),
            });
            alive.clear();
            self.server.sculk.present_scratch = alive;
        }
    }
    /// Entity.move emits on the authoritative server too, for each ServerPlayer.
    pub(in crate::game) fn tick_player_sculk_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        // The player.
        let player = lp.common.pl.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.health.health(),
                p.flying,
            )
        });
        if let Some((at, on_ground, health, flying)) = player {
            let crouch = self.server_acting_sneak(lp);
            if on_ground && !self.common.spectator(&lp.common) {
                self.step_on_redstone_ore(lp, at, crouch);
            }
            let vehicle = self.server_acting_vehicle_id(lp);
            self.mount_events(lp, Who::Player, vehicle, true);
            let in_water = self.in_water_at(lp, at);
            self.entity_motion_events(
                lp,
                Who::Player,
                at,
                on_ground,
                in_water,
                crouch && on_ground,
                flying,
                false,
            );
            if let Some(last) = lp.pl.sculk_last_health
                && health < last
            {
                self.post_entity_event(lp, "minecraft:entity_damage", Who::Player);
            }
            lp.pl.sculk_last_health = Some(health);
        }
    }
    /// The block entity phase for sculk: vibration tickers and catalysts, in
    /// the order the block entities were added (`Level.tickBlockEntities`).
    pub(in crate::game::server_side) fn tick_sculk_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        self.sculk_prepare(lp);
        self.sculk_sync_index(lp);
        if lp.common.lv.world.block_entities.active_sculk_empty() || lp.lv.sculk.index.is_empty() {
            return Ok(());
        }
        // `ServerLevel.shouldTickBlocksAt` in a block-ticking chunk, from
        // every player's tickets (`update_chunk_tickets`), once the chunk is
        // lit: asked once per chunk, as the sensors share few chunks. Nothing
        // a sculk tick does loads, unloads or lights a chunk or moves a ticket.
        let mut ticking = std::mem::take(&mut self.server.sculk.scratch.ticking_chunks);
        ticking.clear();
        let mut due = std::mem::take(&mut self.server.sculk.scratch.due_sculk);
        due.clear();
        let mut idle = std::mem::take(&mut self.server.sculk.scratch.idle_sculk);
        idle.clear();
        {
            let levels = lp.lv.chunk_ticking.tickets.levels();
            let chunks = &lp.common.lv.world.chunks;
            let ticks = |cx: i32, cz: i32| {
                *ticking.entry((cx, cz)).or_insert_with(|| {
                    levels.block_ticking(cx, cz) && chunks.get(&(cx, cz)).is_some_and(|c| c.lit)
                })
            };
            // Visit active sculk block entities sorted by insertion rank to match `index.iter()`.
            collect_due_sculk(
                &lp.lv.sculk.index,
                &lp.common.lv.world.block_entities,
                &lp.common.lv.world.entities_pending,
                ticks,
                &mut due,
                &mut idle,
            );
        }
        for key in idle.drain(..) {
            lp.common.lv.world.block_entities.refresh_sculk_active(key);
        }
        let mut res = Ok(());
        for (_, key, adjacent) in due.drain(..) {
            if let Err(err) = self.tick_sculk_block(lp, key, adjacent) {
                res = Err(err);
                break;
            }
            lp.common.lv.world.block_entities.refresh_sculk_active(key);
        }
        ticking.clear();
        self.server.sculk.scratch.ticking_chunks = ticking;
        self.server.sculk.scratch.due_sculk = due;
        self.server.sculk.scratch.idle_sculk = idle;
        res
    }
    /// `SpawnUtil.trySpawnMob(WARDEN, TRIGGERED, level, pos, 20, 5, 6,
    /// ON_TOP_OF_COLLIDER, false)`: every candidate spot creates a warden
    /// (`EntityType.create` draws its yaw from the level random and
    /// `finalizeSpawn` plays its agitated sound), which is discarded when
    /// `checkSpawnObstruction` fails.
    pub(in crate::game) fn try_summon_warden(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        warning: i32,
    ) -> bool {
        if warning < 4 {
            return false;
        }
        let Some(kind) = self.common.res.mob_types().get("minecraft:warden").cloned() else {
            return false;
        };
        for _ in 0..20 {
            let r = lp.common.lv.world.random.get_mut();
            let dx = r.next_int_bound(11).unwrap_or(0) - 5;
            let dz = r.next_int_bound(11).unwrap_or(0) - 5;
            let Some(at) = self.spawn_position(lp, key.0 + dx, key.1 + 6, key.2 + dz, 6) else {
                continue;
            };
            let spot = [
                f64::from(at.0) + 0.5,
                f64::from(at.1),
                f64::from(at.2) + 0.5,
            ];
            let yaw = mod_api::client::camera::wrap_degrees(
                lp.common.lv.world.random.get_mut().next_float() * 360.0,
            );
            let id = self.take_entity_id();
            let (own, uuid) = sunrise_sim::mobs::living_random();
            let Some(mut new) = Self::unadmitted_mob(
                id,
                uuid,
                Vec3::new(spot[0], spot[1], spot[2]),
                Mob::with_random(kind.clone(), yaw, own),
            ) else {
                continue;
            };
            // Warden.finalizeSpawn, then Mob.finalizeSpawn's draws from the
            // level random: the follow range bonus and left-handedness.
            let mut events = Vec::new();
            warden::finalize(
                &mut new.mob,
                &new.base,
                new.synced.read(),
                true,
                &mut events,
            );
            let _ = self.handle_mob_events(lp, events);
            let r = lp.common.lv.world.random.get_mut();
            let bonus = r.triangle(0.0, 0.11485000000000001);
            new.mob.attrs.follow_range += new.mob.kind.follow_range * bonus;
            new.mob.update_max_visited_nodes();
            let _left_handed = r.next_float() < 0.05;
            if !self.warden_fits(lp, new.bounds()) {
                continue;
            }
            let key = self.admit_new_mob_with_synced(lp, new.base, new.cold, new.mob, &new.synced);
            self.lan_add_joined(lp, key);
            return true;
        }
        false
    }

    /// Run `f` with the player as the cause of the block changes it makes.
    pub fn with_player_actor<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
    ) -> T {
        let prior = self.server.sculk.actor.replace(Who::Player);
        let out = f(self, lp);
        self.server.sculk.actor = prior;
        out
    }

    /// The `sculk` control command: listeners and their vibrations, or a
    /// test charge for the nearest catalyst.
    pub(in crate::game) fn sculk_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        words: &[&str],
    ) -> Result<serde_json::Value> {
        match words.get(1).copied() {
            Some("charge") => {
                let num = |i: usize| -> Result<f64> {
                    Ok(words.get(i).ok_or("missing argument")?.parse::<f64>()?)
                };
                let at = [num(2)?, num(3)?, num(4)?];
                let amount = num(5)? as u32;
                let taken = self.catalyst_takes_experience(lp, at, |_, _lp| amount);
                Ok(serde_json::json!({ "ok": true, "taken": taken }))
            }
            Some("dig") => {
                // Let every warden's minute of calm run out.
                let wardens: Vec<EntityKey> = {
                    let view = lp.common.lv.store.view();
                    view.iter_bases()
                        .filter(|(key, _)| {
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(*key)
                                .is_some_and(|m| m.species() == Species::Warden)
                        })
                        .map(|(key, _)| key)
                        .collect()
                };
                for key in wardens {
                    if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                        warden::expire_dig_cooldown(m);
                    }
                }
                Ok(serde_json::json!({ "ok": true }))
            }
            Some("warn") => {
                let level = words.get(2).ok_or("missing level")?.parse::<i32>()?;
                self.server.sculk.tracker.set_warning_level(level);
                Ok(serde_json::json!({ "ok": true }))
            }
            _ => Ok(self.sculk_status(lp)),
        }
    }
    /// The `sculk` control command's listing.
    pub(in crate::game::server_side) fn sculk_status(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> serde_json::Value {
        let listeners: Vec<serde_json::Value> = lp
            .lv
            .sculk
            .index
            .iter()
            .filter_map(|key| match lp.common.lv.world.block_entities.get(key) {
                Some(BlockEntity::Sculk(e)) => Some(serde_json::json!({
                    "pos": [key.0, key.1, key.2],
                    "kind": e.id(),
                    "current": e.vibration.current.map(|i| i.event),
                    "travel": e.vibration.travel,
                    "last_frequency": e.last_frequency,
                    "warning_level": e.warning_level,
                    "cursors": e.spreader.cursors.len(),
                })),
                _ => None,
            })
            .collect();
        serde_json::json!({
            "listeners": listeners,
            "warning_level": self.server.sculk.tracker.warning_level,
            "cooldown": self.server.sculk.tracker.cooldown_ticks,
            "darkness": 0.0,
            "chunks_known": lp.lv.sculk.known.len(),
        })
    }
    /// `WardenSpawnTrackerCommand`: clear the player's tracker or set its
    /// warning level.
    pub(in crate::game::server_side) fn cmd_warden_spawn_tracker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: Option<i32>,
    ) {
        use sunrise_game_data::text::Text;
        let key = match level {
            Some(level) => {
                self.server.sculk.tracker.set_warning_level(level);
                "commands.warden_spawn_tracker.set.success.single"
            }
            None => {
                self.server.sculk.tracker.reset();
                "commands.warden_spawn_tracker.clear.success.single"
            }
        };
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
        {
            self.server_system_message(
                lp,
                Text::translate(key, &[Text::literal(super::chat_common::PLAYER_NAME)]),
            );
        }
    }
    /// `ServerPlayer`'s `warden_spawn_tracker` from the player data.
    pub(in crate::game) fn load_warden_tracker(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if self.server.sculk.tracker_loaded {
            return;
        }
        self.server.sculk.tracker_loaded = true;
        use sunrise_sim::lan::PlayerProgress as _;
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let owner_extra = self
            .server
            .lan
            .as_ref()
            .and_then(|host| {
                let uuid = host.owner.as_ref()?.uuid;
                host.hub.guests.iter().find(|g| g.uuid == uuid)
            })
            .and_then(|g| players.progress_view(g.player))
            .map(|p| &p.data.persistent)
            .unwrap_or(&lp.pl.data.persistent);
        let tag = owner_extra
            .as_ref()
            .and_then(|p| p.get("warden_spawn_tracker"))
            .or_else(|| {
                self.common
                    .level
                    .player_extra
                    .as_ref()
                    .and_then(|p| p.get("warden_spawn_tracker"))
            });
        if let Some(tag) = tag {
            self.server.sculk.tracker = WardenSpawnTracker::from_nbt(tag);
        }
    }
    /// Whether a mod canceled the `ServerPlayer.tick` of the world's owner, whose warden spawn
    /// tracker this is: looked up only when a Pre canceled a player.
    pub(in crate::game::server_side) fn owner_tick_canceled(&self) -> bool {
        !self.common.creatures.canceled_players.is_empty()
            && self
                .server
                .lan
                .as_ref()
                .and_then(|host| {
                    let uuid = host.owner.as_ref()?.uuid;
                    host.hub.guests.iter().find(|g| g.uuid == uuid)
                })
                .is_some_and(|g| self.player_tick_canceled(g.conn))
    }
    /// The tracker as saved, once it has been loaded.
    pub(in crate::game::server_side) fn warden_tracker_tag(
        &self,
    ) -> Option<sunrise_core::nbt::Tag> {
        self.server
            .sculk
            .tracker_loaded
            .then(|| self.server.sculk.tracker.to_nbt())
    }
    /// Write the tracker into the player data being saved. With a LAN owner,
    /// `store_owner` rewrites that from the owner's guest, so it puts the
    /// tracker there as well (`playerdata::with_warden`).
    pub(in crate::game::server_side) fn save_warden_tracker(&mut self) {
        let Some(tag) = self.warden_tracker_tag() else {
            return;
        };
        let extra = self
            .common
            .level
            .player_extra
            .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
        if let sunrise_core::nbt::Tag::Compound(map) = extra {
            map.insert("warden_spawn_tracker".into(), tag);
        }
    }
    /// Who is causing the block changes being processed.
    pub(in crate::game) fn sculk_actor(&self) -> Option<Who> {
        self.server.sculk.actor
    }

    // ---- setup and the block entity index ----

    pub fn sculk_prepare(&mut self, _lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.sculk.tables.built {
            return;
        }
        let registry = self.common.pack.assets.registry;
        let n = registry.len();
        let tag = |name: &str| {
            self.common
                .res
                .items()
                .block_tags
                .get(name)
                .cloned()
                .unwrap_or_default()
        };
        let (wool, dampening, resonators, climbable) = (
            tag("minecraft:occludes_vibration_signals"),
            tag("minecraft:dampens_vibrations"),
            tag("minecraft:vibration_resonators"),
            tag("minecraft:climbable"),
        );
        let mut t = Tables {
            built: true,
            kinds: vec![0; n],
            occludes: vec![false; n],
            dampens: vec![false; n],
            resonator: vec![false; n],
            climbable: vec![false; n],
            redstone_ore: vec![false; n],
        };
        for i in 0..n {
            let facts = self.common.res.facts().get(BlockStateId(i as u32));
            let name: &str = &facts.name;
            t.kinds[i] = match name {
                "minecraft:sculk_sensor" => KIND_SENSOR,
                "minecraft:calibrated_sculk_sensor" => KIND_CALIBRATED,
                "minecraft:sculk_shrieker" => KIND_SHRIEKER,
                "minecraft:sculk_catalyst" => KIND_CATALYST,
                _ => 0,
            };
            t.occludes[i] = wool.contains(name);
            t.dampens[i] = dampening.contains(name);
            t.resonator[i] = resonators.contains(name);
            t.climbable[i] = climbable.contains(name);
            t.redstone_ore[i] = matches!(
                name,
                "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
            );
        }
        self.common.level_data.sculk_watched = t.kinds.iter().map(|k| *k != 0).collect();
        self.server.sculk.tables = t;
    }
    pub(in crate::game::server_side) fn kind_of_state(&self, state: u32) -> u8 {
        self.server
            .sculk
            .tables
            .kinds
            .get(state as usize)
            .copied()
            .unwrap_or(0)
    }
    pub(in crate::game::server_side) fn state_is(
        &self,
        table: &[bool],
        state: BlockStateId,
    ) -> bool {
        table.get(state.0 as usize).copied().unwrap_or(false)
    }
    pub(in crate::game::server_side) fn entity_for_kind(kind: u8) -> Option<SculkEntity> {
        Some(SculkEntity::new(match kind {
            KIND_SENSOR => SculkKind::Sensor,
            KIND_CALIBRATED => SculkKind::Calibrated,
            KIND_SHRIEKER => SculkKind::Shrieker,
            KIND_CATALYST => SculkKind::Catalyst,
            _ => return None,
        }))
    }
    /// Find the sculk blocks of chunks that just became resident, and apply
    /// the block writes recorded since the last tick.
    pub fn sculk_sync_index(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        // Chunks that arrived or left (every half second is plenty).
        // Nothing to do while no chunk came or went.
        let revision = lp.common.lv.world.chunks.membership_revision();
        if lp.lv.sculk.ticks.is_multiple_of(10) && lp.lv.sculk.known_revision != Some(revision) {
            lp.lv.sculk.known_revision = Some(revision);
            let chunks = &lp.common.lv.world.chunks;
            let loaded: FxHashSet<(i32, i32)> = chunks.keys().copied().collect(); // LOOKUP
            let arrived: Vec<(i32, i32)> = chunks
                .ordered_keys()
                .filter(|key| !lp.lv.sculk.known.contains(key))
                .collect();
            for key in arrived {
                self.sculk_scan_chunk(lp, key);
            }
            // LOOKUP: the chunks that left, dropped in one pass: a player leaving unloads thousands at once.
            let gone: FxHashSet<(i32, i32)> =
                lp.lv.sculk.known.difference(&loaded).copied().collect();
            if !gone.is_empty() {
                lp.lv
                    .sculk
                    .index
                    .retain(|p| !gone.contains(&(p.0 >> 4, p.2 >> 4)));
            }
            lp.lv.sculk.known = loaded;
        }
        self.sculk_sync_writes(lp);
        self.sculk_sync_retired(lp);
    }

    fn sculk_sync_retired(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !lp.common.lv.world.block_entities.has_retired_sculk() {
            return;
        }
        let retired: Vec<_> = lp
            .common
            .lv
            .world
            .block_entities
            .drain_retired_sculk()
            .collect();
        for pos in retired {
            if !matches!(
                lp.common.lv.world.block_entities.get(&pos),
                Some(BlockEntity::Sculk(_))
            ) {
                lp.lv.sculk.index.remove(&pos);
            }
        }
    }

    /// `LevelChunk.setBlockState`: finish sculk placement before a command
    /// or `BlockItem.updateCustomBlockEntityTag` loads saved entity fields.
    pub(in crate::game) fn sculk_place_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: BlockStateId,
    ) -> bool {
        self.sculk_prepare(lp);
        if self.kind_of_state(state.0) == 0 {
            return false;
        }
        self.sculk_sync_writes(lp);
        true
    }

    /// `LevelChunk.removeGameEventListener`: unregister a sculk block entity's
    /// game-event listener when its block entity is removed.
    pub(super) fn sculk_unregister_listener(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) {
        lp.lv.sculk.index.remove(&key);
    }

    pub(in crate::game::server_side) fn sculk_sync_writes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if lp.common.lv.world.watched_writes.is_empty() {
            return;
        }
        let writes = std::mem::take(&mut lp.common.lv.world.watched_writes);
        let mut touched: Vec<(i32, i32, i32)> = Vec::new();
        let mut seen: FxHashSet<(i32, i32, i32)> = FxHashSet::default(); // LOOKUP
        for write in writes {
            let (old_kind, new_kind) =
                (self.kind_of_state(write.old), self.kind_of_state(write.new));
            if old_kind == new_kind {
                continue;
            }
            if seen.insert(write.pos) {
                touched.push(write.pos);
            }
            if let Some(retired_gen) = write.retired_generation
                && lp.common.lv.world.block_entities.generation(&write.pos) == Some(retired_gen)
                && matches!(
                    lp.common.lv.world.block_entities.get(&write.pos),
                    Some(BlockEntity::Sculk(_))
                )
            {
                lp.common.lv.world.block_entities.remove(&write.pos);
            }
            lp.lv.sculk.index.remove(&write.pos);
        }
        for key in touched {
            let final_kind = self.kind_of_state(lp.common.lv.world.block(key.0, key.1, key.2).0);
            if final_kind != 0
                && let Some(e) = Self::entity_for_kind(final_kind)
            {
                let already_placed = matches!(
                    lp.common.lv.world.block_entities.get(&key),
                    Some(BlockEntity::Sculk(existing)) if existing.kind == e.kind
                );
                if !already_placed {
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert(key, BlockEntity::Sculk(Box::new(e)));
                }
                lp.lv.sculk.index.insert(key);
            } else {
                lp.lv.sculk.index.remove(&key);
            }
        }
    }
    pub(in crate::game::server_side) fn sculk_scan_chunk(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32),
    ) {
        let Some(chunk) = lp.common.lv.world.chunks.get(&key).cloned() else {
            return;
        };
        let mut found = Vec::new();
        for (s, section) in chunk.sections.iter().enumerate() {
            let y0 = lp.common.lv.world.bottom_y() + s as i32 * 16;
            // Without a sculk state in its palette, no block of the section
            // is one: most sections are passed over without reading a block.
            if !section.blocks.maybe_has(|v| self.kind_of_state(v) != 0) {
                continue;
            }
            if section.blocks.uniform().is_some() {
                // A uniform section of sculk blocks does not exist.
                continue;
            }
            let mut a = [0u32; 4096];
            section.unpack(&mut a);
            for (i, v) in a.iter().enumerate() {
                if self.kind_of_state(*v) != 0 {
                    let (x, z, y) = (i & 15, (i >> 4) & 15, i >> 8);
                    found.push((
                        key.0 * 16 + x as i32,
                        y0 + y as i32,
                        key.1 * 16 + z as i32,
                        *v,
                    ));
                }
            }
        }
        for (x, y, z, state) in found {
            let pos = (x, y, z);
            if !matches!(
                lp.common.lv.world.block_entities.get(&pos),
                Some(BlockEntity::Sculk(_))
            ) && let Some(e) = Self::entity_for_kind(self.kind_of_state(state))
            {
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(pos, BlockEntity::Sculk(Box::new(e)));
            }
            lp.lv.sculk.index.insert(pos);
        }
    }
    pub(in crate::game::server_side) fn sculk_entity_ref(
        lp: &crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> Option<&SculkEntity> {
        match lp.common.lv.world.block_entities.get(&key) {
            Some(BlockEntity::Sculk(e)) => Some(e),
            _ => None,
        }
    }
    pub(in crate::game::server_side) fn sculk_entity<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> Option<&'a mut SculkEntity> {
        match lp.common.lv.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Sculk(e)) => Some(e),
            _ => None,
        }
    }

    // ---- contexts ----

    pub(in crate::game) fn state_dampens(&self, state: Option<BlockStateId>) -> bool {
        state.is_some_and(|s| self.state_is(&self.server.sculk.tables.dampens, s))
    }
    /// `GameEvent.Context.of(mob, state)`.
    pub(in crate::game) fn mob_context(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        state: Option<BlockStateId>,
    ) -> Context {
        let mob = mob_key(lp, id).and_then(|key| {
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
        });
        self.context_of_mob(mob, id, mob_has_rider(lp, id), state)
    }
    pub(in crate::game::server_side) fn context_of_mob(
        &self,
        mob: Option<sunrise_sim::mobs::MobRead<'_>>,
        id: u32,
        riding: bool,
        state: Option<BlockStateId>,
    ) -> Context {
        Context {
            source: Some(Who::Mob(id).into()),
            owner: None,
            affected_state: state,
            source_uuid: None,
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: false,
            stepping_carefully: false,
            dampens: mob.is_some_and(|m| m.mob.species() == Species::Warden),
            targetable: mob.is_some_and(|m| warden::can_be_targeted(m.mob, m.base, m.synced)),
            living: true,
            player: riding,
        }
    }
    pub(in crate::game) fn who_context(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) -> Context {
        match who {
            Some(Who::Player) => self.player_context(lp, state),
            Some(Who::Mob(id)) => self.mob_context(lp, id, state),
            None => Context {
                affected_state: state,
                dampening_state: self.state_dampens(state),
                ..Context::default()
            },
        }
    }

    pub(in crate::game::server_side) fn event_source_context(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: Option<EventSource>,
        state: Option<BlockStateId>,
    ) -> Context {
        match source {
            Some(EventSource::Entity(id)) => self.entity_event_context(lp, id, state),
            _ => self.who_context(lp, source.and_then(EventSource::actor), state),
        }
    }
    /// `LivingEntity.onEquipItem`'s game event for a mob: EQUIP when the new
    /// stack is equippable in that slot, UNEQUIP when the slot is emptied.
    pub(in crate::game) fn mob_equip_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
        equip: bool,
    ) {
        let event = if equip {
            "minecraft:equip"
        } else {
            "minecraft:unequip"
        };
        let ctx = self.who_context(lp, Some(Who::Mob(id)), None);
        self.post_game_event(lp, event, at, ctx);
    }

    // ---- posting ----

    /// The context with the saved identities of its source and owner, as
    /// `VibrationInfo`'s constructor takes them from the entities when the
    /// event is heard. Only what the context already names is filled.
    pub(in crate::game) fn with_vibration_uuids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mut ctx: Context,
    ) -> Context {
        let names_player = (ctx.source_uuid.is_none()
            && ctx.source.and_then(EventSource::actor) == Some(Who::Player))
            || (ctx.owner_uuid.is_none() && ctx.owner == Some(Who::Player));
        let player = names_player
            .then(|| self.capture_player_source(lp))
            .flatten();
        if ctx.source_uuid.is_none() {
            ctx.source_uuid = match ctx.source {
                Some(EventSource::Entity(id)) => entity_uuid_of(&lp.common.lv.store, id),
                source => {
                    self.vibration_uuid(lp, source.and_then(EventSource::actor), player.as_ref())
                }
            };
        }
        if ctx.owner_uuid.is_none() {
            ctx.owner_uuid = self.vibration_uuid(lp, ctx.owner, player.as_ref());
        }
        ctx
    }
    /// The saved UUID of a vibration's source: a mob's through the save layer's `save_who_uuid`, the player's from its captured source.
    pub(in crate::game::server_side) fn vibration_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Option<Who>,
        player: Option<&PlayerSource>,
    ) -> Option<[i32; 4]> {
        match who {
            Some(who @ Who::Mob(_)) => self.save_who_uuid(lp, who),
            Some(Who::Player) => player.map(|player| player.facts.uuid),
            None => None,
        }
    }
    /// The mob at `key` hears a game event, if it is a warden or an allay.
    pub(in crate::game) fn mob_listen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
        source: Option<ActorLock>,
    ) {
        let Some(species) =
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .filter(|m| m.synced.alive())
                .map(|m| m.mob.species())
        else {
            return;
        };
        if species == Species::Warden {
            self.warden_listen(lp, key, event, pos, ctx, source);
        }
        if species == Species::Allay {
            self.allay_listen(lp, key, event, pos, ctx);
            // Allay.JukeboxListener, its own listener beside the vibrations'.
            let playing = match event {
                "minecraft:jukebox_play" => Some(true),
                "minecraft:jukebox_stop_play" => Some(false),
                _ => None,
            };
            let Some(base) = lp.common.lv.store.base(key) else {
                return;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
                return;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return;
            };
            if let Some(playing) = playing
                && allay::hears_jukebox(m, base, pos)
            {
                let at = pos.map(|v| v.floor() as i32);
                allay::set_jukebox_playing(m, base, synced, at, playing, server_damage_tags!(self));
            }
        }
    }
    /// A game event at a block (`Level.gameEvent(source, event, pos)`).
    pub(in crate::game) fn post_block_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        pos: [i32; 3],
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        let ctx = self.who_context(lp, who, state);
        self.post_game_event(lp, event, center((pos[0], pos[1], pos[2])), ctx);
    }
    /// `LivingEntity.actuallyHurt`'s damage vibration, heard as the hit lands;
    /// the end-of-tick scan then knows this damage.
    pub(in crate::game) fn mob_damage_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        if let Some(t) = mob_key(lp, id)
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .and_then(|m| m.last_damage.map(|(_, t)| t))
        {
            lp.lv.sculk.damaged.insert(id, t);
        }
        self.post_entity_event(lp, "minecraft:entity_damage", Who::Mob(id));
    }
    /// A game event of an entity at its position.
    pub(in crate::game) fn post_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        who: Who,
    ) {
        let at = match who {
            Who::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]),
            Who::Mob(id) => mob_key(lp, id)
                .and_then(|key| lp.common.lv.store.base(key))
                .map(|base| {
                    let p = base.position();
                    [p.x, p.y, p.z]
                }),
        };
        if let Some(at) = at {
            self.post_game_event_with(lp, event, at, |g, lp| g.who_context(lp, Some(who), None));
        }
    }
    /// `LevelEvent::GameEvent` from the block behaviour library.
    pub(in crate::game) fn sculk_level_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        event: &'static str,
        state: Option<BlockStateId>,
    ) {
        let who = self.server.sculk.actor;
        self.post_block_game_event(lp, event, [pos.x, pos.y, pos.z], who, state);
    }

    pub(in crate::game::server_side) fn occluded(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        origin: [f64; 3],
        dest: [f64; 3],
    ) -> bool {
        sculk::is_occluded(origin, dest, |p| {
            self.state_is(
                &self.server.sculk.tables.occludes,
                lp.common.lv.world.block(p.x, p.y, p.z),
            )
        })
    }
    /// `VibrationSystem.Listener.handleGameEvent` for a sculk block.
    pub(in crate::game) fn sculk_listen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
        source: Option<ActorLock>,
    ) {
        let Some(entity) = Self::sculk_entity_ref(lp, key) else {
            lp.lv.sculk.index.remove(&key);
            return;
        };
        let (kind, radius, busy) = (
            entity.kind,
            entity.listener_radius(),
            entity.vibration.current.is_some(),
        );
        if kind == SculkKind::Catalyst || busy {
            return;
        }
        let source_block = block_of(pos);
        if dist_sqr(source_block, key) > i64::from(radius * radius) {
            return;
        }
        let tags = self.items().game_event_tags.clone();
        let listens = match kind {
            SculkKind::Shrieker => sculk::shrieker_can_listen(&tags, event),
            _ => sculk::is_vibration(&tags, event),
        };
        // VibrationSystem.User.isValidVibration: a player sneaking past a
        // sensor, whose step it ignores, is AVOID_VIBRATION (sensors only;
        // a shrieker cannot trigger it).
        if listens
            && matches!(kind, SculkKind::Sensor | SculkKind::Calibrated)
            && ctx.source == Some(Who::Player.into())
            && !ctx.spectator
            && ctx.stepping_carefully
            && sculk::ignored_when_sneaking(&tags, event)
        {
            self.trigger_player_of(lp, source, "minecraft:avoid_vibration");
        }
        if !sculk::valid_vibration(&tags, listens, event, ctx) {
            return;
        }
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        let can_receive = match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                // The sensor does not hear its own placement or removal.
                let own = source_block == [key.0, key.1, key.2]
                    && matches!(event, "minecraft:block_destroy" | "minecraft:block_place");
                let frequency = self.mob_maps().vibration_frequency(event);
                let calibrated_out = kind == SculkKind::Calibrated && {
                    let back = self.calibrated_signal(lp, key);
                    back != 0 && frequency != back
                };
                !own && !calibrated_out
                    && frequency != 0
                    && self
                        .common
                        .res
                        .behaviours()
                        .sculk_sensor_can_activate(state)
            }
            SculkKind::Shrieker => !self.shrieker_shrieking(state) && ctx.player,
            SculkKind::Catalyst => false,
        };
        if !can_receive {
            return;
        }
        let dest = center(key);
        if self.occluded(lp, pos, dest) {
            return;
        }
        let distance = {
            let d = [pos[0] - dest[0], pos[1] - dest[1], pos[2] - dest[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32
        };
        let time = self.common.level_data.game_time;
        if let Some(entity) = self.sculk_entity(lp, key) {
            entity.vibration.schedule(
                Info {
                    event,
                    distance,
                    pos,
                    source: ctx.source,
                    owner: ctx.owner,
                    source_uuid: ctx.source_uuid,
                    owner_uuid: ctx.owner_uuid,
                },
                time,
            );
        }
    }
    pub(in crate::game::server_side) fn calibrated_signal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> i32 {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut value = 0;
        self.with_level(lp, |b, level, ticks| {
            value = b.calibrated_back_signal(level, ticks, pos);
        });
        value
    }
    pub(in crate::game::server_side) fn shrieker_shrieking(&self, state: BlockStateId) -> bool {
        self.state_property(state, "shrieking") == Some("true")
    }
    pub fn state_property(&self, state: BlockStateId, key: &str) -> Option<&str> {
        self.common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get(key))
            .map(String::as_str)
    }

    /// `Warden.VibrationUser`: accept a vibration for the warden at `key`.
    pub(in crate::game::server_side) fn warden_listen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
        source: Option<ActorLock>,
    ) {
        let now = self.common.level_data.game_time;
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let id = base.id.get();
        let ctx = {
            let at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            warden::heard_by(*ctx, at.teams_view(), id)
        };
        let tags = self.items().game_event_tags.clone();
        let (occludes, world) = (&self.server.sculk.tables.occludes, &lp.common.lv.world);
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return;
        };
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let avoided = warden::listen(mob, base, synced, now, event, pos, &ctx, &tags, |a, b| {
            sculk::is_occluded(a, b, |p| {
                let state = world.block(p.x, p.y, p.z);
                occludes.get(state.0 as usize).copied().unwrap_or(false)
            })
        });
        if avoided {
            self.trigger_player_of(lp, source, "minecraft:avoid_vibration");
        }
    }

    /// `VibrationSystem.Listener.handleGameEvent` for the allay at `key` (`Allay.VibrationUser`).
    pub(in crate::game::server_side) fn allay_listen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
    ) {
        let now = self.common.level_data.game_time;
        let (occludes, world) = (&self.server.sculk.tables.occludes, &lp.common.lv.world);
        let dimension = lp.common.lv.dim().id();
        let tags = self.items().game_event_tags.clone();
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return;
        };
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        allay::listen(
            mob,
            base,
            synced,
            now,
            event,
            pos,
            ctx,
            &tags,
            dimension,
            |a, b| {
                sculk::is_occluded(a, b, |p| {
                    let state = world.block(p.x, p.y, p.z);
                    occludes.get(state.0 as usize).copied().unwrap_or(false)
                })
            },
        );
    }

    // ---- ticking ----

    /// The entity phase of a tick for sculk: the player's warden spawn
    /// tracker (`ServerPlayer.tick`), and the events of entities standing on
    /// and moving over blocks.
    pub fn tick_sculk_entities(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        lp.lv.sculk.ticks = lp.lv.sculk.ticks.wrapping_add(1);
        // Its steps as spans for `sunrise-report` (nothing is read while spans are off).
        let mut laps = sunrise_level::spans::laps();
        self.sculk_prepare(lp);
        laps.lap("sculk_prepare");
        self.load_warden_tracker(lp);
        // Tick the owner's warden spawn tracker once per server tick unless canceled.
        if self.server.level_pass.first && !self.owner_tick_canceled() {
            self.server.sculk.tracker.tick();
        }
        laps.lap("sculk_wardens");
        self.sculk_step_on(lp);
        laps.lap("sculk_step_on");
        self.tick_entity_events(lp);
        laps.lap("sculk_entity_events");
    }
    pub(in crate::game) fn tick_sculk_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        adjacent: bool,
    ) -> Result<()> {
        let time = self.common.level_data.game_time;
        let Some(entity) = self.sculk_entity(lp, key) else {
            lp.lv.sculk.index.remove(&key);
            return Ok(());
        };
        match entity.kind {
            SculkKind::Catalyst => {
                // SculkCatalystBlockEntity.serverTick.
                let mut spreader = std::mem::take(&mut entity.spreader);
                if !spreader.cursors.is_empty() {
                    let origin = BlockPos::new(key.0, key.1, key.2);
                    self.with_level(lp, |b, level, ticks| {
                        b.sculk_update_cursors(level, ticks, &mut spreader, origin, true);
                    });
                    self.server_process_level_events(lp)?;
                }
                if let Some(e) = self.sculk_entity(lp, key) {
                    // Cursors added while spreading keep their place.
                    let added = std::mem::take(&mut e.spreader);
                    e.spreader = spreader;
                    for c in added.cursors {
                        e.spreader.add_cursor(c);
                    }
                }
            }
            SculkKind::Sensor | SculkKind::Calibrated | SculkKind::Shrieker => {
                let tick = entity
                    .vibration
                    .tick(time, adjacent, true, |d| d.floor() as i32);
                if let Some((info, travel)) = tick.started {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    self.vibration_particle(lp, source, info.pos, center(key), travel);
                }
                if let Some((info, travel)) = tick.resumed {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    let dest = center(key);
                    let initial = info.distance.floor() as i32;
                    // `tryReloadVibrationParticle` works in doubles.
                    let alpha = if initial > 0 {
                        1.0 - f64::from(travel) / f64::from(initial)
                    } else {
                        0.0
                    };
                    let current_pos = [
                        info.pos[0] + (dest[0] - info.pos[0]) * alpha,
                        info.pos[1] + (dest[1] - info.pos[1]) * alpha,
                        info.pos[2] + (dest[2] - info.pos[2]) * alpha,
                    ];
                    self.vibration_particle(lp, source, current_pos, dest, travel);
                }
                if let Some(info) = tick.received {
                    self.sculk_receive(lp, key, info)?;
                }
            }
        }
        Ok(())
    }

    // ---- sensors ----

    /// `onReceiveVibration` of a sensor or a shrieker.
    pub(in crate::game::server_side) fn sculk_receive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        info: Info,
    ) -> Result<()> {
        let Some(entity) = Self::sculk_entity_ref(lp, key) else {
            return Ok(());
        };
        let (kind, radius) = (entity.kind, entity.listener_radius());
        let origin = block_of(info.pos);
        let distance = (dist_sqr(origin, key) as f64).sqrt() as f32;
        let block = match kind {
            SculkKind::Sensor => "minecraft:sculk_sensor",
            SculkKind::Calibrated => "minecraft:calibrated_sculk_sensor",
            SculkKind::Shrieker => "minecraft:sculk_shrieker",
            SculkKind::Catalyst => "minecraft:sculk_catalyst",
        };
        let mut cancel = false;
        self.native_block_receive_game(
            lp,
            lp.common.lv.dim().id(),
            [key.0, key.1, key.2],
            block,
            info.event,
            &mut cancel,
        );
        if cancel {
            return Ok(());
        }
        match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                let state = lp.common.lv.world.block(key.0, key.1, key.2);
                if self
                    .common
                    .res
                    .behaviours()
                    .sculk_sensor_can_activate(state)
                {
                    let frequency = self.mob_maps().vibration_frequency(info.event);
                    if let Some(e) = self.sculk_entity(lp, key) {
                        e.last_frequency = frequency;
                    }
                    let power = sculk::redstone_strength(distance, radius);
                    self.activate_sensor(lp, key, info.source, power, frequency)?;
                }
            }
            SculkKind::Shrieker => {
                let by_player = info.owner.or(info.source.and_then(EventSource::actor));
                self.try_shriek(
                    lp,
                    key,
                    by_player == Some(Who::Player) || self.rides_player(lp, by_player),
                )?;
            }
            SculkKind::Catalyst => {}
        }
        Ok(())
    }
    pub(in crate::game) fn rides_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Option<Who>,
    ) -> bool {
        matches!(who, Some(Who::Mob(id)) if mob_has_rider(lp, id))
    }
    /// `SculkSensorBlock.activate`.
    pub(in crate::game::server_side) fn activate_sensor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        source: Option<EventSource>,
        power: i32,
        frequency: i32,
    ) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        self.with_level(lp, |b, level, ticks| {
            b.sculk_sensor_activate(level, ticks, pos, power)
        });
        self.server_process_level_events(lp)?;
        // tryResonateVibration.
        if (1..=15).contains(&frequency) {
            for direction in Direction::ALL {
                let n = direction.normal();
                let relative = (key.0 + n[0], key.1 + n[1], key.2 + n[2]);
                let state = lp.common.lv.world.block(relative.0, relative.1, relative.2);
                if self.state_is(&self.server.sculk.tables.resonator, state) {
                    let ctx = self.event_source_context(lp, source, Some(state));
                    self.post_game_event(
                        lp,
                        sculk::RESONANCE[frequency as usize - 1],
                        center(relative),
                        ctx,
                    );
                    self.server_play_sound(
                        "minecraft:block.amethyst_block.resonate",
                        center(relative),
                        1.0,
                        sculk::resonance_pitch(frequency),
                    );
                }
            }
        }
        let ctx = self.event_source_context(lp, source, None);
        self.post_game_event(lp, sculk::TENDRILS_CLICKING, center(key), ctx);
        self.with_level(lp, |b, level, ticks| {
            b.sculk_sensor_click(level, ticks, pos)
        });
        self.server_process_level_events(lp)
    }
    /// `SculkSensorBlock.stepOn` and `SculkShriekerBlock.stepOn`: standing on
    /// them is heard (or seen) every tick.
    pub(in crate::game::server_side) fn sculk_step_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.sculk_sync_retired(lp);
        if lp.lv.sculk.index.is_empty() {
            return;
        }
        self.sculk_step_on_player(lp);
        if lp.lv.sculk.index.is_empty() {
            return;
        }
        let mut standing = std::mem::take(&mut self.server.sculk.standing_scratch);
        standing.clear();
        let view = lp.common.lv.store.view();
        for (entity, base) in view.iter_bases() {
            let alive = lp.common.lv.bodies.mobs.contains(entity)
                && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity)
                    .is_some_and(|synced| synced.alive());
            if alive && base.flags.contains(BaseFlags::ON_GROUND) {
                standing.push(Standing::Mob {
                    id: base.id.get(),
                    key: entity,
                });
            }
        }
        if !standing.is_empty() {
            self.sculk_stand_on(lp, &standing);
        }
        standing.clear();
        self.server.sculk.standing_scratch = standing;
    }
    /// `stepOn` for the player in place: the host, or a guest swapped in
    /// (`guest_server_tick`), as a server has no player of its own.
    pub(in crate::game) fn sculk_step_on_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.sculk_sync_retired(lp);
        if lp.lv.sculk.index.is_empty() {
            return;
        }
        if let Some(p) = lp.common.pl.player.as_ref()
            && p.ground.on_ground
        {
            let at = [p.position.x, p.position.y, p.position.z];
            let key = (
                at[0].floor() as i32,
                (at[1] - 0.2).floor() as i32,
                at[2].floor() as i32,
            );
            if lp.lv.sculk.index.contains(&key)
                && let Some(source) = self.capture_player_source(lp)
            {
                self.sculk_stand_on(lp, &[Standing::Player(source)]);
            }
        }
    }
    pub(in crate::game::server_side) fn sculk_stand_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        standing: &[Standing],
    ) {
        for (index, entry) in standing.iter().enumerate() {
            if index > 0 {
                self.sculk_between_candidates_probe(lp, index);
            }
            let (who, at, is_warden, source_uuid) = match *entry {
                Standing::Mob { id, key } => {
                    let Some(base) = lp.common.lv.store.base(key).filter(|base| {
                        base.id.get() == id && base.flags.contains(BaseFlags::ON_GROUND)
                    }) else {
                        continue;
                    };
                    let Some(mob) = sunrise_sim::mobs::mob_read(
                        &lp.common.lv.bodies.mobs,
                        &lp.common.lv.store,
                        key,
                    )
                    .filter(|m| m.synced.alive()) else {
                        continue;
                    };
                    let p = base.position();
                    let warden = mob.mob.species() == Species::Warden;
                    (Who::Mob(id), [p.x, p.y, p.z], warden, Some(base.uuid))
                }
                Standing::Player(source) => {
                    (Who::Player, source.facts.at, false, Some(source.facts.uuid))
                }
            };
            // getOnPosLegacy: 0.2 below the feet.
            let key = (
                at[0].floor() as i32,
                (at[1] - 0.2).floor() as i32,
                at[2].floor() as i32,
            );
            if !lp.lv.sculk.index.contains(&key) {
                continue;
            }
            let state = lp.common.lv.world.block(key.0, key.1, key.2);
            match self.kind_of_state(state.0) {
                KIND_SENSOR | KIND_CALIBRATED => {
                    if is_warden
                        || !self
                            .common
                            .res
                            .behaviours()
                            .sculk_sensor_can_activate(state)
                    {
                        continue;
                    }
                    let calibrated = self.kind_of_state(state.0) == KIND_CALIBRATED;
                    if calibrated {
                        let back = self.calibrated_signal(lp, key);
                        if back != 0 && back != 1 {
                            continue;
                        }
                    }
                    let dest = center(key);
                    let d = [at[0] - dest[0], at[1] - dest[1], at[2] - dest[2]];
                    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
                    let time = self.common.level_data.game_time;
                    if let Some(e) = self.sculk_entity(lp, key) {
                        e.vibration.schedule(
                            Info {
                                event: "minecraft:step",
                                distance,
                                pos: at,
                                source: Some(who.into()),
                                owner: None,
                                source_uuid,
                                owner_uuid: None,
                            },
                            time,
                        );
                    }
                }
                KIND_SHRIEKER => {
                    let by_player = who == Who::Player || self.rides_player(lp, Some(who));
                    if by_player {
                        let _ = self.try_shriek(lp, key, true);
                    }
                }
                _ => {}
            }
        }
    }

    // ---- shriekers ----

    pub(in crate::game::server_side) fn can_respond(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        state: BlockStateId,
    ) -> bool {
        use sunrise_world::food::Difficulty;
        self.state_property(state, "can_summon") == Some("true")
            && self.common.level_data.health_rules.difficulty != Difficulty::Peaceful
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_WARDENS)
    }
    /// `SculkShriekerBlockEntity.tryShriek`.
    pub(in crate::game::server_side) fn try_shriek(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        by_player: bool,
    ) -> Result<()> {
        if !by_player {
            return Ok(());
        }
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        if self.shrieker_shrieking(state) {
            return Ok(());
        }
        if let Some(e) = self.sculk_entity(lp, key) {
            e.warning_level = 0;
        }
        if !self.can_respond(lp, state) || self.try_to_warn(lp, key) {
            self.shriek(lp, key)?;
        }
        Ok(())
    }
    /// `WardenSpawnTracker.tryWarn` for the one player.
    pub(in crate::game::server_side) fn try_to_warn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> bool {
        let c = center(key);
        let view = lp.common.lv.store.view();
        let warden_nearby = view.iter_bases().any(|(key, base)| {
            let at = base.position();
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .is_some_and(|m| {
                    m.mob.species() == Species::Warden
                        && m.synced.alive()
                        && (at.x - c[0]).abs() < 24.0
                        && (at.y + f64::from(m.mob.height()) / 2.0 - c[1]).abs() < 24.0
                        && (at.z - c[2]).abs() < 24.0
                })
        });
        // The only player is the one who set it off.
        let mut trackers = [self.server.sculk.tracker];
        let level = WardenSpawnTracker::try_warn(&mut trackers, warden_nearby);
        self.server.sculk.tracker = trackers[0];
        match level {
            Some(level) => {
                if let Some(e) = self.sculk_entity(lp, key) {
                    e.warning_level = level;
                }
                true
            }
            None => false,
        }
    }
    /// `SculkShriekerBlockEntity.shriek`.
    pub(in crate::game::server_side) fn shriek(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        self.with_level(lp, |b, level, ticks| {
            b.sculk_shrieker_shriek(level, ticks, pos)
        });
        self.server_process_level_events(lp)?;
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, sculk::SHRIEK, center(key), ctx);
        Ok(())
    }
    /// The shriek ended (or the block went away while shrieking).
    pub(in crate::game::server_side) fn shrieker_respond(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        state: BlockStateId,
        warning: i32,
    ) {
        if !(self.can_respond(lp, state) && warning > 0) {
            return;
        }
        if !self.try_summon_warden(lp, key, warning) {
            self.warden_reply_sound(lp, key, warning);
        }
        self.apply_darkness(lp, center(key), 40.0);
    }
    /// A `shrieker_respond` block event.
    pub(in crate::game) fn shrieker_block_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        let key = (pos.x, pos.y, pos.z);
        let warning = Self::sculk_entity_ref(lp, key).map_or(0, |e| e.warning_level);
        self.shrieker_respond(lp, key, state, warning);
    }
    pub(in crate::game::server_side) fn warden_reply_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        warning: i32,
    ) {
        let sound = match warning {
            1 => "minecraft:entity.warden.nearby_close",
            2 => "minecraft:entity.warden.nearby_closer",
            3 => "minecraft:entity.warden.nearby_closest",
            4 => "minecraft:entity.warden.listening_angry",
            _ => return,
        };
        let r = lp.common.lv.world.random.get_mut();
        let mut offset = |v: i32| v + r.next_int_bound(21).unwrap_or(0) - 10;
        let at = [
            f64::from(offset(key.0)),
            f64::from(offset(key.1)),
            f64::from(offset(key.2)),
        ];
        self.server_play_sound(sound, at, 5.0, 1.0);
    }
    /// `SpawnUtil.moveToPossibleSpawnPosition` with `ON_TOP_OF_COLLIDER`.
    pub(in crate::game) fn spawn_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        x: i32,
        y: i32,
        z: i32,
        range: i32,
    ) -> Option<(i32, i32, i32)> {
        use sunrise_sim::mobs::data;
        let flags = |b: BlockStateId| self.common.res.mob_data().state(b);
        let mut search = y;
        let mut above = lp.common.lv.world.block(x, search, z);
        for _ in (-range..=range).rev() {
            search -= 1;
            let current = lp.common.lv.world.block(x, search, z);
            let empty_above = flags(above).top == 0.0;
            let full_top = flags(current).flags & data::STURDY_TOP != 0;
            if empty_above && full_top {
                return Some((x, search + 1, z));
            }
            above = current;
        }
        None
    }
    /// `Warden.checkSpawnObstruction`: no liquid in its box, no living entity
    /// in the way (`isUnobstructed`), and no block collision.
    pub(in crate::game) fn warden_fits(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        bounds: Aabb,
    ) -> bool {
        let player_blocks = self
            .level_players_iter(lp)
            .any(|p| p.alive && !p.spectator && p.bounds.intersects(bounds));
        let view = lp.common.lv.store.view();
        let mob_blocks = view.iter_bases().any(|(key, base)| {
            !base.is_removed()
                && lp.common.lv.bodies.mobs.contains(key)
                && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .is_some_and(|synced| synced.alive())
                && lp
                    .common
                    .lv
                    .store
                    .bounds(key)
                    .is_some_and(|other| other.intersects(bounds))
        });
        if player_blocks || mob_blocks {
            return false;
        }
        let others: Vec<sunrise_sim::mobs::Seen> = Vec::new();
        let mob_at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
        let w = mob_at.mob_world_base(&others);
        let min = bounds.min_position();
        let max = bounds.max_position();
        // Level.containsAnyLiquid: floor(min) up to ceil(max), exclusive.
        for x in min.x.floor() as i32..max.x.ceil() as i32 {
            for y in min.y.floor() as i32..max.y.ceil() as i32 {
                for z in min.z.floor() as i32..max.z.ceil() as i32 {
                    if w.fluid(x, y, z) != sunrise_items::blocks::Fluid::None {
                        return false;
                    }
                }
            }
        }
        w.no_collision(bounds)
    }

    /// `Warden.applyDarknessAround` / `MobEffectUtil.addEffectToPlayersAround`.
    pub(in crate::game) fn apply_darkness(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        radius: f64,
    ) {
        self.for_each_player(lp, |g, lp| g.darkness_on_player(lp, at, radius));
    }
    pub(in crate::game::server_side) fn darkness_on_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        radius: f64,
    ) {
        if lp.common.pl.creative || self.common.spectator(&lp.common) {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let d = [
            p.position.x - at[0],
            p.position.y - at[1],
            p.position.z - at[2],
        ];
        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] >= radius * radius {
            return;
        }
        if let Some(active) = lp.common.pl.potion_effects.get("darkness")
            && active.duration > warden::DARKNESS_REAPPLY - 1
        {
            return;
        }
        // `new MobEffectInstance(DARKNESS, 260, 0, false, false)`: no
        // particles and no icon (#11385).
        let effect =
            sunrise_level::effects::EffectInstance::new("darkness", warden::DARKNESS_DURATION, 0)
                .with_flags(false, false);
        self.add_player_effect(lp, effect);
    }

    // ---- catalysts ----

    /// `SculkCatalystBlockEntity.CatalystListener.handleGameEvent` for the
    /// death of a mob: the nearest catalyst within 8 blocks takes its
    /// experience. Returns whether it was consumed.
    pub(in crate::game) fn catalyst_takes_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        experience: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> u32,
    ) -> bool {
        // GameEventDispatcher: catalysts are BY_DISTANCE listeners, handled
        // nearest first (exact distance to the block centre); a tie keeps the
        // order they were visited in: chunk x, chunk z, section y, then the
        // order they registered in. The first one takes the experience.
        let source = block_of(at);
        let mut candidates: Vec<(f64, (i32, i32, i32), usize, (i32, i32, i32))> = Vec::new();
        for (order, key) in lp.lv.sculk.index.iter().copied().enumerate() {
            if dist_sqr(source, key) > 64 {
                continue;
            }
            let is_catalyst = matches!(
                lp.common.lv.world.block_entities.get(&key),
                Some(BlockEntity::Sculk(e)) if e.kind == SculkKind::Catalyst
            );
            if is_catalyst {
                let c = center(key);
                let d = (at[0] - c[0]).powi(2) + (at[1] - c[1]).powi(2) + (at[2] - c[2]).powi(2);
                candidates.push((d, (key.0 >> 4, key.2 >> 4, key.1 >> 4), order, key));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let nearest = candidates.first().map(|c| (c.3, ()));
        let Some((key, _)) = nearest else {
            return false;
        };
        let xp = experience(self, lp);
        if xp > 0 {
            // sourcePosition.relative(UP, 0.5)
            let start = BlockPos::new(source[0], (at[1] + 0.5).floor() as i32, source[2]);
            if let Some(e) = self.sculk_entity(lp, key) {
                e.spreader.add_cursors(start, xp as i32);
            }
        }
        self.catalyst_bloom(lp, key);
        true
    }
    pub(in crate::game::server_side) fn catalyst_bloom(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) {
        let pos = BlockPos::new(key.0, key.1, key.2);
        self.with_level(lp, |b, level, ticks| {
            b.sculk_catalyst_bloom(level, ticks, pos)
        });
        self.native_sculk_bloom(lp, lp.common.lv.dim().id(), [key.0, key.1, key.2]);
        let _ = self.server_process_level_events(lp);
        let c = center(key);
        self.server_send_particles(
            sunrise_sim::lan::server_effects::ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: sunrise_sim::lan::server_effects::ServerParticle::simple(
                    ParticleType::SculkSoul,
                ),
                at: [c[0], c[1] + 0.65, c[2]],
                spread: [0.2, 0.0, 0.2],
                speed: [0.0; 3],
                count: 2,
                randomization: 0,
                except: None,
            },
            lp,
        );
        let pitch = 0.6 + lp.common.lv.world.random.get_mut().next_float() * 0.4;
        self.server_play_sound("minecraft:block.sculk_catalyst.bloom", c, 2.0, pitch);
    }

    /// `ServerLevel.sendParticles(new VibrationParticleOption(...))` from `VibrationSystem.Ticker`.
    pub(in crate::game::server_side) fn vibration_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: PositionSource,
        from: [f64; 3],
        _to: [f64; 3],
        ticks: i32,
    ) {
        self.server_send_particles(
            sunrise_sim::lan::server_effects::ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: sunrise_sim::lan::server_effects::ServerParticle::vibration(
                    source, ticks,
                ),
                at: from,
                spread: [0.0; 3],
                speed: [0.0; 3],
                count: 1,
                randomization: 0,
                except: None,
            },
            lp,
        );
    }
    /// A vibration travelling to a warden or allay (`MobEvent::Vibration`).
    pub(in crate::game) fn mob_vibration_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: sunrise_protocol::entity_data::PositionSource,
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
    ) {
        let source =
            sunrise_gameplay_common::game::lan_particle_data::particle_position_source(&source);
        self.vibration_particle(lp, source, from, to, ticks);
    }

    // ---- entity events ----

    /// `Projectile.shoot` / `onHit`: a projectile of `owner` at a position.
    pub(in crate::game) fn projectile_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let mut ctx = Context::default();
        if event == "minecraft:projectile_shoot" {
            // The shooter is the source of the shot.
            ctx = self.who_context(lp, owner, None);
        } else {
            ctx.owner = owner;
            ctx.player = owner == Some(Who::Player) || self.rides_player(lp, owner);
        }
        self.post_game_event(lp, event, at, ctx);
    }
    /// Retain the projectile as the landing event source and the
    /// shooter as its owner, even when the projectile is held out for ticking.
    pub(in crate::game) fn projectile_landed_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let ctx = Context {
            source: (id != 0).then_some(EventSource::Entity(id)),
            owner,
            player: owner == Some(Who::Player) || self.rides_player(lp, owner),
            ..Context::default()
        };
        self.post_game_event(lp, "minecraft:projectile_land", at, ctx);
    }
    /// `Projectile.onHit`: entity hits post at the ray point with no affected state;
    /// block hits post at the block center with the post-callback block state.
    pub(in crate::game) fn projectile_hit_landed_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        owner: Option<Who>,
        hit: sunrise_sim::projectiles::Hit,
    ) {
        match hit {
            sunrise_sim::projectiles::Hit::Entity { at, .. } => {
                self.projectile_landed_event(lp, id, owner, [at.x, at.y, at.z]);
            }
            sunrise_sim::projectiles::Hit::Block { pos, .. } => {
                self.projectile_block_landed_event(lp, id, owner, pos);
            }
            sunrise_sim::projectiles::Hit::None => {}
        }
    }
    /// `Projectile.onHit` on a block: `PROJECTILE_LAND` at block center with post-callback state.
    pub(in crate::game) fn projectile_block_landed_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        owner: Option<Who>,
        pos: [i32; 3],
    ) {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        let ctx = Context {
            source: (id != 0).then_some(EventSource::Entity(id)),
            owner,
            player: owner == Some(Who::Player) || self.rides_player(lp, owner),
            dampening_state: self.state_dampens(Some(state)),
            affected_state: Some(state),
            ..Context::default()
        };
        self.post_game_event(lp, "minecraft:projectile_land", at, ctx);
    }
    /// The state HIT_GROUND names for an entity of `bounds` landing at
    /// `position` (`Entity.checkFallDamage`): its supporting block's
    /// (`mainSupportingBlockPos`), else the block at `getOnPosLegacy`.
    pub(in crate::game) fn landing_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        position: Vec3,
        bounds: Aabb,
    ) -> BlockStateId {
        let p = self
            .supporting_block(lp, position, bounds)
            .unwrap_or_else(|| {
                BlockPos::new(
                    position.x.floor() as i32,
                    (position.y - 0.2).floor() as i32,
                    position.z.floor() as i32,
                )
            });
        lp.common.lv.world.block(p.x, p.y, p.z)
    }
    /// The player shot or threw something.
    pub(in crate::game::server_side) fn player_projectile_shot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some(p) = lp.common.pl.player.as_ref() {
            let at = [
                p.position.x,
                p.position.y + f64::from(lp.common.pl.eye),
                p.position.z,
            ];
            self.projectile_event(lp, "minecraft:projectile_shoot", Some(Who::Player), at);
        }
    }

    /// `Entity.checkFallDamage` for item movement: retain a fall across an
    /// exact-height contact, without changing the saved fall-distance getter.
    pub(in crate::game::server_side) fn item_landing_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        previous: Vec3,
        position: Vec3,
        on_ground: bool,
    ) {
        let at = [position.x, position.y, position.z];
        if self.in_water_at(lp, at) {
            lp.lv.sculk.falling_items.remove(&id);
            return;
        }
        if position.y < previous.y {
            lp.lv.sculk.falling_items.insert(id);
        }
        if on_ground && lp.lv.sculk.falling_items.remove(&id) {
            // EntityType.ITEM: 0.25 by 0.25.
            let bounds = Aabb::new(
                Vec3::new(position.x - 0.125, position.y, position.z - 0.125),
                Vec3::new(position.x + 0.125, position.y + 0.25, position.z + 0.125),
            );
            self.post_landing_event(lp, position, bounds, false);
        }
    }

    /// `Entity.checkFallDamage` emits HIT_GROUND after the block's fallOn.
    pub(in crate::game) fn post_landing_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        position: Vec3,
        bounds: Aabb,
        living: bool,
    ) {
        if self.common.options.execution_role.is_client() {
            return;
        }
        self.sculk_prepare(lp);
        let state = self.landing_state(lp, position, bounds);
        let mut context = self.who_context(lp, None, Some(state));
        context.living = living;
        self.post_game_event(
            lp,
            "minecraft:hit_ground",
            [position.x, position.y, position.z],
            context,
        );
    }

    /// `RedStoneOreBlock.stepOn`: standing on the ore lights it, unless the
    /// entity is stepping carefully (`attack_block` only lights an unlit ore).
    pub(in crate::game) fn step_on_redstone_ore(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        carefully: bool,
    ) {
        if carefully {
            return;
        }
        // getOnPosLegacy: 0.2 below the feet.
        let pos = [
            at[0].floor() as i32,
            (at[1] - 0.2).floor() as i32,
            at[2].floor() as i32,
        ];
        self.sculk_prepare(lp);
        if !self.section_may_hold_redstone_ore(lp, pos) {
            return;
        }
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if self.state_is(&self.server.sculk.tables.redstone_ore, state) {
            let _ = self.attack_block(lp, pos);
        }
    }

    /// Whether the palette of the section holding `pos` has a redstone ore state, read once per section until the tick, a block write or a chunk change.
    fn section_may_hold_redstone_ore(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        let world = &lp.common.lv.world;
        let stamp = (
            lp.lv.sculk.ticks,
            world.revision,
            world.chunks.membership_revision(),
        );
        let memo = &mut lp.lv.sculk.ore_sections;
        if memo.stamp != stamp {
            memo.stamp = stamp;
            memo.may_hold.clear();
        }
        let section = (pos[0] >> 4, pos[1] >> 4, pos[2] >> 4);
        if let Some(&may_hold) = memo.may_hold.get(&section) {
            return may_hold;
        }
        let ore = &self.server.sculk.tables.redstone_ore;
        let may_hold = world.chunk_at(section.0, section.2).is_some_and(|chunk| {
            chunk.section_index(pos[1]).is_some_and(|s| {
                chunk.sections[s]
                    .blocks
                    .maybe_has(|v| ore.get(v as usize).copied().unwrap_or(false))
            })
        });
        memo.may_hold.insert(section, may_hold);
        may_hold
    }

    /// The named test cut between two candidates of `sculk_stand_on`: runs the probe a test installed with the next candidate's index.
    fn sculk_between_candidates_probe(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
        _index: usize,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(mut probe) = standing_probe::take() {
            probe(self, _lp, _index);
            standing_probe::restore(probe);
        }
    }

    /// `RedStoneOreBlock.useItemOn`: a right-click lights the ore whatever the
    /// hand holds. PASS when the hand holds a `BlockItem` whose
    /// `BlockPlaceContext.canPlace()` is true; SUCCESS otherwise. The ore is lit
    /// first (`interact`, with neighbour updates), so the gate reads the level as
    /// that left it.
    pub(in crate::game::server_side) fn use_redstone_ore(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &super::Hit,
        held: Option<&sunrise_items::items::ItemStack>,
    ) -> Result<Option<mod_api::InteractionResult>> {
        use mod_api::InteractionResult as Answer;
        if !matches!(
            &*self.block_name(lp, hit.pos),
            "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
        ) {
            return Ok(None);
        }
        self.attack_block(lp, hit.pos)?;
        let passes =
            self.redstone_ore_passes_to_placement(lp, hit, held, self.server_acting_sneak(lp));
        Ok(Some(if passes {
            Answer::Pass
        } else {
            Answer::Success
        }))
    }

    /// Where the vehicle `id` stands: a mob, boat, minecart or cushion.
    pub(in crate::game::server_side) fn vehicle_position(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[f64; 3]> {
        let p = lp.common.lv.store.base(entity_key(lp, id)?)?.position();
        Some([p.x, p.y, p.z])
    }
    /// `Entity.startRiding` and `removeVehicle`: `entity_mount` at the new
    /// vehicle and `entity_dismount` at the old one, derived from the vehicle
    /// the rider has now and the one it had last tick. `announce` is false
    /// for a rider first seen riding.
    pub(in crate::game) fn mount_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        who: Who,
        vehicle: Option<u32>,
        announce: bool,
    ) {
        let last = match who {
            Who::Player => lp.pl.sculk_mount,
            Who::Mob(_) => lp.lv.sculk.mounts.get(&who).copied(),
        };
        // Riding nothing, as last tick: nothing to tell or keep.
        if vehicle.is_none() && last.is_none() {
            return;
        }
        let now = vehicle.and_then(|id| self.vehicle_position(lp, id));
        if last.map(|l| l.0) != vehicle {
            if let Some((_, at)) = last {
                let ctx = self.who_context(lp, Some(who), None);
                self.post_game_event(lp, "minecraft:entity_dismount", at, ctx);
            }
            if let (true, Some(at)) = (announce, now) {
                let ctx = self.who_context(lp, Some(who), None);
                self.post_game_event(lp, "minecraft:entity_mount", at, ctx);
            }
        }
        // A vehicle that is gone keeps the spot it was last seen at.
        let kept = last.filter(|l| Some(l.0) == vehicle).map(|l| l.1);
        let entry = match (vehicle, now.or(kept)) {
            (Some(id), Some(at)) => Some((id, at)),
            _ => None,
        };
        match who {
            Who::Player => lp.pl.sculk_mount = entry,
            Who::Mob(_) => match entry {
                Some(entry) => {
                    lp.lv.sculk.mounts.insert(who, entry);
                }
                None => {
                    lp.lv.sculk.mounts.remove(&who);
                }
            },
        }
    }
    pub(in crate::game) fn in_water_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) -> bool {
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        self.common
            .res
            .facts()
            .get(lp.common.lv.world.block(x, y, z))
            .fluid
            == sunrise_items::blocks::Fluid::Water
    }
    /// `Entity.checkSupportingBlock`: the block under this box closest to the
    /// entity. Everything but the player works it out when it asks (Breeze ground dust too).
    pub(in crate::game) fn supporting_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        position: Vec3,
        bounds: Aabb,
    ) -> Option<BlockPos> {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        let foot = Aabb::new(
            Vec3::new(min.x, min.y - 1.0e-6, min.z),
            Vec3::new(max.x, min.y, max.z),
        );
        let mut scene = sunrise_level::collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        sunrise_world::ground_support::find_supporting_block(
            &mut scene,
            sunrise_world::collision_context::CollisionContext::position(position.y),
            position,
            foot,
            1_000_000,
        )
        .ok()
        .flatten()
    }
    /// `Entity.mainSupportingBlockPos` of a player or mob on the ground.
    pub(in crate::game::server_side) fn main_support(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        who: Who,
    ) -> Option<BlockPos> {
        match who {
            Who::Player => lp.common.pl.player.as_ref()?.ground.supporting_block,
            Who::Mob(id) => {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(mob_key(lp, id)?)?
                    .ground
                    .supporting_block
            }
        }
    }
    pub(in crate::game) fn motion_steps_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        who: Who,
    ) -> Option<&'a mut Option<Steps>> {
        match who {
            Who::Player => Some(&mut lp.pl.sculk_steps),
            Who::Mob(id) => {
                let key = mob_key(lp, id)?;
                Some(&mut lp.common.lv.bodies.mobs.get_mut(key)?.movement_emission)
            }
        }
    }

    /// `Entity.move`'s emission: footsteps, swimming, landing and splashes.
    pub(in crate::game) fn entity_motion_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        who: Who,
        at: [f64; 3],
        on_ground: bool,
        in_water: bool,
        discrete: bool,
        flying: bool,
        warden: bool,
    ) {
        self.sculk_prepare(lp);
        // Standing as it stood with no step due (a mob outside the simulation
        // distance, or one at rest): nothing below would change or be heard.
        let Some(slot) = self.motion_steps_mut(lp, who) else {
            return;
        };
        if let Some(e) = slot.as_ref()
            && e.last == at
            && e.on_ground == on_ground
            && e.in_water == in_water
            && e.move_dist <= e.next_step
        {
            return;
        }
        let entry = slot.get_or_insert(Steps {
            move_dist: 0.0,
            next_step: 1.0,
            last: at,
            on_ground,
            in_water,
        });
        let previous = *entry;
        entry.last = at;
        entry.on_ground = on_ground;
        entry.in_water = in_water;
        let (dx, dy, dz) = (
            at[0] - previous.last[0],
            at[1] - previous.last[1],
            at[2] - previous.last[2],
        );
        // Entity.checkFallDamage: touching down after falling, with the state
        // of mainSupportingBlockPos (the block's state at getOnPosLegacy without one).
        if on_ground && (!previous.on_ground || dy < -1.0e-6) && dy < 0.0 && !in_water {
            let state = match self.main_support(lp, who) {
                Some(support) => lp.common.lv.world.block(support.x, support.y, support.z),
                None => lp.common.lv.world.block(
                    at[0].floor() as i32,
                    (at[1] - 0.2).floor() as i32,
                    at[2].floor() as i32,
                ),
            };
            self.post_game_event_with(lp, "minecraft:hit_ground", at, |g, lp| {
                g.who_context(lp, Some(who), Some(state))
            });
        }
        // Entity.updateInWaterStateAndDoFluidPushing: entering water splashes.
        if in_water && !previous.in_water {
            self.post_entity_event(lp, "minecraft:splash", who);
        }
        // Player.getMovementEmission.
        if flying || discrete {
            return;
        }
        let horizontal = ((dx * dx + dz * dz).sqrt() * f64::from(0.6f32)) as f32;
        // Entity.getOnPos without a supporting block. Finding a mob's support
        // waits for a step that is due: this runs for every mob on every tick.
        let unsupported = lp.common.lv.world.block(
            at[0].floor() as i32,
            (at[1] - 1.0e-5).floor() as i32,
            at[2].floor() as i32,
        );
        let climbable = self.state_is(&self.server.sculk.tables.climbable, unsupported);
        let travelled = if climbable {
            ((dx * dx + dy * dy + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        } else {
            horizontal
        };
        let Some(entry) = self.motion_steps_mut(lp, who).and_then(Option::as_mut) else {
            return;
        };
        entry.move_dist += travelled;
        let move_dist = entry.move_dist;
        if move_dist <= entry.next_step {
            return;
        }
        // Entity.applyMovementEmissionAndPlaySound: the state at getOnPos, so a
        // carpet and not the block under it.
        let state = match on_ground.then(|| self.main_support(lp, who)).flatten() {
            Some(support) => lp.common.lv.world.block(support.x, support.y, support.z),
            None => unsupported,
        };
        let air = self.common.res.facts().is_air(state);
        let Some(entry) = self.motion_steps_mut(lp, who).and_then(Option::as_mut) else {
            return;
        };
        if !air {
            let steps_on_block = on_ground || climbable;
            if steps_on_block {
                entry.next_step = if warden {
                    // Warden.nextStep
                    move_dist + 0.55
                } else {
                    (move_dist as i32).wrapping_add(1) as f32
                };
                self.post_game_event_with(lp, "minecraft:step", at, |g, lp| {
                    g.who_context(lp, Some(who), Some(state))
                });
            } else if in_water {
                entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
                self.post_entity_event(lp, "minecraft:swim", who);
            }
        }
    }
    /// `LivingEntity.die` with the catalyst's reach: a death event for mob `id` at `at`.
    pub(in crate::game) fn sculk_mob_died(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: sunrise_sim::mobs::MobRead<'_>,
        id: u32,
        at: [f64; 3],
    ) {
        let ctx = self.context_of_mob(Some(m), id, mob_has_rider(lp, id), None);
        self.post_game_event(lp, "minecraft:entity_die", at, ctx);
    }
    /// `Entity.kill` for an entity that is no mob (`BlockAttachedEntity.kill`,
    /// `ArmorStand.kill`, `VehicleEntity.destroy`): removed, then
    /// `gameEvent(ENTITY_DIE, attributedTo != null ? attributedTo : this)` at
    /// the entity's position. `by_player`: the player's hit killed it, so the
    /// player is the source. Nonliving self sources retain their entity id
    /// even though they have no Who handle.
    pub(in crate::game) fn entity_killed_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        by_player: bool,
    ) {
        self.entity_killed_event_by(lp, at, by_player.then_some(super::commands::Target::Player));
    }
    /// `BlockAttachedEntity.kill` / `ArmorStand.kill` with DamageSource.getEntity.
    pub(in crate::game) fn entity_killed_event_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        self.entity_event_by(lp, "minecraft:entity_die", at, source);
    }
}

/// `Bee.isFlapping` (flying, every other tick) and `Bat.isFlapping`
/// (awake, every tenth tick). Bird distance thresholds run in mob movement.
pub(in crate::game) fn flaps(species: Species, resting: bool, on_ground: bool, age: u32) -> bool {
    match species {
        Species::Bee => !on_ground && age.is_multiple_of(2),
        Species::Bat => !resting && age.is_multiple_of(10),
        _ => false,
    }
}

pub(in crate::game) fn event_cause(
    source: Option<EventSource>,
    acting_player: Option<u32>,
) -> Option<u32> {
    match source {
        Some(EventSource::Player) => acting_player,
        Some(EventSource::Mob(id) | EventSource::Entity(id)) => Some(id),
        None => None,
    }
}

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    #[test]
    fn game_event_cause_uses_acting_guest() {
        assert_eq!(event_cause(Some(Who::Player.into()), Some(42)), Some(42));
        assert_eq!(event_cause(Some(Who::Player.into()), None), None);
        assert_eq!(event_cause(Some(Who::Mob(7).into()), Some(42)), Some(7));
        assert_eq!(
            event_cause(Some(EventSource::Entity(99)), Some(42)),
            Some(99)
        );
        assert_eq!(event_cause(None, Some(42)), None);
    }

    #[test]
    #[ignore = "daily"]
    fn dropped_wool_dampens_its_own_vibrations() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::Arc;
        use sunrise_items::items::ItemStack;
        use sunrise_level::chunk::Chunk;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let sensor = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_sensor")
                    .unwrap();
                lp.common.lv.world.set(1, 64, 1, sensor).unwrap();
                game.sculk_sync_index(lp);
                game.spawn_item(
                    lp,
                    ItemStack::new("minecraft:white_wool", 1),
                    [3.5, 64.0, 1.5],
                    [0.0; 3],
                    0,
                );
                let item_ids = |lp: &crate::game::server_side::ServerTurn| -> Vec<u32> {
                    let view = lp.common.lv.store.view();
                    view.iter_bases()
                        .filter(|(key, _)| matches!(view.body(*key), Some(FamilyBody::Item(_))))
                        .map(|(_, base)| base.id.get())
                        .collect()
                };
                let wool = item_ids(lp)[0];
                let entity = game.entity(lp, wool).unwrap();
                assert!(game.entity_game_event(lp, entity, "minecraft:step"));
                assert!(
                    game.sculk_entity(lp, (1, 64, 1))
                        .unwrap()
                        .vibration
                        .selector
                        .current
                        .is_none()
                );
                game.spawn_item(
                    lp,
                    ItemStack::new("minecraft:stone", 1),
                    [3.5, 64.0, 1.5],
                    [0.0; 3],
                    0,
                );
                let id = *item_ids(lp).iter().find(|&&id| id != wool).unwrap();
                let entity = game.entity(lp, id).unwrap();
                assert!(game.entity_game_event(lp, entity, "minecraft:step"));
                let (info, _) = game
                    .sculk_entity(lp, (1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .unwrap();
                assert_eq!(info.source, Some(EventSource::Entity(id)));
                game.sculk_entity(lp, (1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current = None;
                game.projectile_landed_event(lp, 123, Some(Who::Player), [3.5, 64.0, 1.5]);
                let (info, _) = game
                    .sculk_entity(lp, (1, 64, 1))
                    .unwrap()
                    .vibration
                    .selector
                    .current
                    .unwrap();
                assert_eq!(info.source, Some(EventSource::Entity(123)));
                assert_eq!(info.owner, Some(Who::Player));
            })
        });
    }

    /// `vanilla_game_event` hears `GameEvent.Context.affectedState`: the state a context
    /// was made with reaches the listener, and a context made with none reads as None.
    #[test]
    #[ignore = "daily"]
    fn vanilla_game_event_carries_the_affected_state() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{Hooks, ModEntry, VanillaGameEventEvent};
        use mod_platform::testing::with_mods;
        use std::sync::{Arc, Mutex};

        struct Heard(Arc<Mutex<Vec<Option<BlockStateId>>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Heard {
            fn vanilla_game_event(
                &self,
                _host: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0
                    .lock()
                    .unwrap()
                    .push(event.affected_state.map(|state| {
                        sunrise_gameplay_common::game::api_values::TryIntoEngine::try_into_engine(
                            &state,
                            &(),
                        )
                        .unwrap()
                    }));
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("heard", Box::new(Heard(heard.clone())))].into();
        with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let state = BlockStateId(3);
                    let placed = game.player_context(lp, Some(state));
                    game.post_game_event(lp, "minecraft:block_place", [0.5, 64.0, 0.5], placed);
                    let stepped = game.who_context(lp, None, None);
                    game.post_game_event(lp, "minecraft:step", [0.5, 64.0, 0.5], stepped);
                })
            });
        });
        assert_eq!(*heard.lock().unwrap(), vec![Some(BlockStateId(3)), None]);
    }

    #[test]
    #[ignore = "daily"]
    fn level_writer_game_event_publishes_on_commit() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::journal_level_write::JournalLevelWrite;
        use mod_api::{GameEventContext, Hooks, LevelWriteHost, ModEntry, VanillaGameEventEvent};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

        struct Heard(Arc<Mutex<Vec<[f64; 3]>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Heard {
            fn vanilla_game_event(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                if event.event == "minecraft:block_change" {
                    self.0.lock().unwrap().push(event.pos);
                }
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("heard", Box::new(Heard(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                    let at = [0.5, 64.0, 0.5];
                    for commit in [false, true] {
                        let result: std::result::Result<(), ()> =
                            game.storage_transaction(lp, |game, lp, _| {
                                let mut journal = JournalLevelWrite::new(lp, game, level).unwrap();
                                let writer: &mut dyn LevelWriteHost = &mut journal;
                                assert!(!writer.game_event(
                                    "test:unknown",
                                    at,
                                    GameEventContext::default()
                                ));
                                assert!(writer.game_event(
                                    "minecraft:block_change",
                                    at,
                                    GameEventContext::default()
                                ));
                                assert!(heard.lock().unwrap().is_empty());
                                commit.then_some(()).ok_or(())
                            });
                        assert_eq!(result.is_ok(), commit);
                    }
                    assert_eq!(*heard.lock().unwrap(), vec![at]);
                })
            });
        });
    }

    /// A queued event keeps the cause it was queued with, whoever acts when it publishes, and a source gone by then has none.
    #[test]
    #[ignore = "daily"]
    fn deferred_game_event_keeps_its_queued_cause() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{Hooks, ModEntry, VanillaGameEventEvent};
        use mod_platform::testing::with_mods;
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay_common::game::journal_level_effects::PendingWrite;
        use sunrise_gameplay_common::game::transactions::{After, TransactionsGameExt as _};

        struct Heard(Arc<Mutex<Vec<Option<u32>>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Heard {
            fn vanilla_game_event(
                &self,
                _host: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.0.lock().unwrap().push(event.cause);
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("heard", Box::new(Heard(heard.clone())))].into();
        with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let at = [0.5, 64.0, 0.5];
                    let sourced = game.player_context(lp, None);
                    game.server.players.forged_actor().entity = Some(7);
                    game.post_game_event(lp, "minecraft:step", at, sourced);
                    game.post_deferred_game_event(
                        lp,
                        "minecraft:step",
                        at,
                        sourced,
                        Some(42),
                        None,
                    );
                    let dim = lp.common.lv.dim();
                    let committed = game.storage_transaction(lp, |game, lp, _| {
                        game.after_commit(
                            lp,
                            After::LevelWrite(Box::new(PendingWrite::GameEvent {
                                level: dim,
                                event: "minecraft:step",
                                at,
                                context: sourced,
                                cause: Some(43),
                                player: None,
                            })),
                        );
                        game.server.players.forged_actor().entity = Some(8);
                        Ok::<(), ()>(())
                    });
                    assert!(committed.is_ok());
                    game.post_deferred_game_event(
                        lp,
                        "minecraft:step",
                        at,
                        sourced,
                        Some(42),
                        Some(DeferredGameEventPlayer {
                            key: sunrise_sim::lan::PlayerKey::from_parts(
                                0xDEAD,
                                std::num::NonZeroU32::MIN,
                            ),
                            body: sunrise_gameplay_common::game::transactions::BodyGuard::Console(
                                sunrise_sim::lan::player_record::PlayerBody {
                                    key: sunrise_sim::lan::PlayerKey::CONSOLE,
                                    guard: sunrise_sim::lan::player_record::BodyGuard::FIRST,
                                },
                            ),
                            facts: SourceFacts {
                                entity_id: 0,
                                uuid: [0; 4],
                                at,
                                dead: false,
                            },
                        }),
                    );
                })
            });
        });
        assert_eq!(
            *heard.lock().unwrap(),
            vec![Some(7), Some(42), Some(43), Some(42)]
        );
    }

    /// A deferred player source killed inside `vanilla_game_event` loses its UUID and shrieker `player` flag even while its corpse stays resident in the same level.
    #[test]
    #[ignore = "daily"]
    fn deferred_game_event_drops_source_and_shrieker_player_when_hook_kills_source() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{Hooks, LivingRef, ModEntry, VanillaGameEventEvent};
        use mod_platform::testing::with_mods;
        use std::sync::{Arc, Mutex};
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::transactions::LevelKey;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::PlayerMotion;

        struct KillInHook {
            causes: Arc<Mutex<Vec<Option<u32>>>>,
            target: Arc<Mutex<Option<LivingRef>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for KillInHook {
            fn vanilla_game_event(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.causes.lock().unwrap().push(event.cause);
                if let Some(living) = *self.target.lock().unwrap() {
                    assert!(living.set_health(host, 0.0));
                }
                mod_api::Flow::Continue
            }
        }

        let causes = Arc::new(Mutex::new(Vec::new()));
        let target = Arc::new(Mutex::new(None));
        let mods = vec![ModEntry::new(
            "kill-in-hook",
            Box::new(KillInHook {
                causes: causes.clone(),
                target: target.clone(),
            }),
        )]
        .into();
        with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    game.sculk_prepare(lp);
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    let sensor = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:sculk_sensor")
                        .unwrap();
                    let shrieker = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:sculk_shrieker")
                        .unwrap();
                    lp.common.lv.world.set(1, 64, 1, sensor).unwrap();
                    lp.common.lv.world.set(2, 64, 1, shrieker).unwrap();
                    game.sculk_sync_index(lp);
                    let console_body =
                        Box::new(PlayerMotion::new(game.motion, Vec3::new(3.5, 64.0, 1.5)));
                    game.with_console_body(lp, console_body, |game, lp| {
                        crate::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 1);
                        let captured = game
                            .capture_player_source(lp)
                            .expect("live player source before hook");
                        let living = LivingRef::new(
                            game.entity(lp, captured.facts.entity_id as u32)
                                .expect("resident player entity"),
                        );
                        *target.lock().unwrap() = Some(living);
                        let at = [3.5, 64.0, 1.5];
                        let sourced = game.player_context(lp, None);
                        game.post_deferred_game_event(
                            lp,
                            "minecraft:step",
                            at,
                            sourced,
                            Some(42),
                            Some(captured.deferred()),
                        );
                        assert!(
                            game.lock_in_level(lp, captured.lock, LevelKey::of(&lp.common.lv)),
                            "corpse remains resident in the same level"
                        );
                        assert!(
                            game.sculk_entity(lp, (2, 64, 1))
                                .unwrap()
                                .vibration
                                .selector
                                .current
                                .is_none(),
                            "shrieker must not qualify when source died in hook"
                        );
                        let (info, _) = game
                            .sculk_entity(lp, (1, 64, 1))
                            .unwrap()
                            .vibration
                            .selector
                            .current
                            .expect("sensor still hears step as source-absent");
                        assert_eq!(info.source, None);
                        assert_eq!(info.source_uuid, None);
                    });
                })
            });
        });
        assert_eq!(*causes.lock().unwrap(), vec![Some(42)]);
    }

    /// Retaining keeps the insertion order and the membership in step.
    #[test]
    fn the_index_retains_in_order() {
        let mut index = Index::default();
        for key in [(5, 0, 0), (40, 1, 0), (6, 2, 17), (-3, 3, 0), (41, 4, 0)] {
            index.insert(key);
        }
        index.retain(|p| p.0 >> 4 != 2 && p.2 >> 4 != 1);
        assert_eq!(index.order, [(5, 0, 0), (-3, 3, 0)]);
        assert!(index.contains(&(5, 0, 0)) && !index.contains(&(41, 4, 0)));
        assert_eq!(index.set.len(), 2);
        index.insert((41, 4, 0));
        assert_eq!(index.iter().last(), Some(&(41, 4, 0)));
    }

    /// The listeners near a point come out as filtering the whole index in
    /// order would give them, through inserts, removals and retains.
    #[test]
    fn listeners_within_a_radius_are_the_filtered_index_in_order() {
        let mut index = Index::default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for step in 0..3000 {
            let key = (next(70), next(40), next(70));
            match step % 7 {
                0..=3 => index.insert(key),
                4..=5 => {
                    let picked = index
                        .order
                        .get(next(1000).unsigned_abs() as usize % index.order.len().max(1))
                        .copied();
                    if let Some(k) = picked {
                        index.remove(&k);
                    }
                }
                _ if step % 500 == 6 => index.retain(|p| (p.0 ^ p.2) & 3 != 0),
                _ => {}
            }
            let at = [next(80), next(50), next(80)];
            let radius = next(16).abs();
            let expected: Vec<_> = index
                .iter()
                .copied()
                .filter(|p| dist_sqr(at, *p) <= i64::from(radius * radius))
                .collect();
            assert_eq!(
                index.within(at, radius),
                expected,
                "step {step} at {at:?} r {radius}"
            );
        }
        assert!(index.cells.values().map(Vec::len).sum::<usize>() == index.order.len());
    }

    /// A bat flaps every tenth tick while it is not resting, whether it is on
    /// the ground or not; a resting bat never flaps and nothing else does.
    #[test]
    fn a_bat_flaps_every_tenth_tick_unless_it_is_resting() {
        assert!(flaps(Species::Bat, false, false, 0));
        assert!(flaps(Species::Bat, false, true, 10));
        assert!(!flaps(Species::Bat, false, false, 11));
        assert!(!flaps(Species::Bat, true, false, 20), "resting");
        assert!(flaps(Species::Bee, false, false, 4));
        assert!(!flaps(Species::Bee, false, true, 4), "a bee on the ground");
        assert!(!flaps(Species::Bat, false, false, 5));
        assert!(!flaps(Species::Cow, false, false, 0));
    }

    #[test]
    fn centres_and_blocks_agree() {
        assert_eq!(center((1, 2, 3)), [1.5, 2.5, 3.5]);
        assert_eq!(block_of([1.5, 2.5, -0.5]), [1, 2, -1]);
        assert_eq!(dist_sqr([0, 0, 0], (3, 4, 0)), 25);
    }

    #[test]
    #[ignore = "daily"]
    fn mob_slots_unwind_restores_active_top_level_and_nested() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{Hooks, ModEntry, VanillaGameEventEvent};
        use mod_platform::testing::with_mods;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        use sunrise_sim::mobs::{Damage, DamageKind};

        struct EventHook {
            events: Arc<Mutex<Vec<String>>>,
            panic_next: Arc<AtomicBool>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for EventHook {
            fn vanilla_game_event(
                &self,
                _host: &mut dyn mod_api::ServerHost,
                event: &mut VanillaGameEventEvent<'_>,
            ) -> mod_api::Flow {
                self.events.lock().unwrap().push(event.event.to_string());
                if self.panic_next.swap(false, Ordering::AcqRel) {
                    panic!("contained vanilla_game_event hook panic");
                }
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let panic_next = Arc::new(AtomicBool::new(false));
        let mods = vec![ModEntry::new(
            "sculk_slot_observer",
            Box::new(EventHook {
                events: heard.clone(),
                panic_next: panic_next.clone(),
            }),
        )]
        .into();

        with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let pig_id = game
                        .spawn_mob_raw(lp, "minecraft:pig", [0.5, 64.0, 0.5], true)
                        .expect("pig spawns");
                    let allay_id = game
                        .spawn_mob_raw(lp, "minecraft:allay", [2.5, 64.0, 0.5], true)
                        .expect("allay spawns");
                    assert!(game.server.sculk.active.is_none());
                    let hurt = |lp: &mut crate::game::server_side::ServerTurn, tick: i64| {
                        let key = mob_key(lp, pig_id).expect("pig is in the store");
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get_mut(key)
                            .expect("pig is a mob")
                            .last_damage = Some((Damage::of(DamageKind::Generic), tick));
                    };

                    // Real VanillaGameEvent hook observes damage events and mod panics are contained cleanly.
                    hurt(lp, 1);
                    game.tick_mob_sculk_events(lp);
                    assert_eq!(
                        heard.lock().unwrap().as_slice(),
                        ["minecraft:entity_damage"]
                    );
                    assert!(game.server.sculk.active.is_none());

                    panic_next.store(true, Ordering::Release);
                    hurt(lp, 2);
                    game.tick_mob_sculk_events(lp);
                    assert!(!panic_next.load(Ordering::Acquire));
                    assert_eq!(
                        heard.lock().unwrap().as_slice(),
                        ["minecraft:entity_damage", "minecraft:entity_damage"]
                    );
                    assert!(game.server.sculk.active.is_none());
                    assert!(game.server.sculk.mob_snapshot_scratch.is_empty());
                    assert!(game.server.sculk.mob_snapshot_scratch.capacity() > 0);

                    // Top-level unwind through tick_mob_sculk_events clears active and restores pooled buffers.
                    hurt(lp, 3);
                    let top = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _fault = GameEventFaultGuard::arm("sculk-top-unwind");
                        game.tick_mob_sculk_events(lp);
                    }));
                    let top_err = top.expect_err("top-level tick_mob_sculk_events should unwind");
                    assert_eq!(top_err.downcast_ref::<&str>(), Some(&"sculk-top-unwind"));
                    assert!(game.server.sculk.active.is_none());
                    assert!(game.server.sculk.pool.listeners.is_empty());
                    assert_eq!(game.server.sculk.pool.next_entity, 0);
                    assert!(game.server.sculk.pool.listeners.capacity() > 0);
                    assert!(game.server.sculk.mob_snapshot_scratch.is_empty());
                    assert!(game.server.sculk.mob_snapshot_scratch.capacity() > 0);

                    // Nested unwind inside a real outer with_mob_sculk_slots restores the exact outer state.
                    game.with_mob_sculk_slots(lp, |game, lp| {
                        let outer = game
                            .server
                            .sculk
                            .active
                            .as_ref()
                            .expect("outer scope is active");
                        let outer_next = outer.next_entity;
                        let outer_listeners = outer.listeners.clone();
                        let allay_key = mob_key(lp, allay_id).expect("allay is in the store");
                        assert_eq!(outer_listeners, vec![allay_key]);

                        // Advance next_entity so inner active differs from outer active.
                        game.spawn_mob_raw(lp, "minecraft:pig", [4.5, 64.0, 0.5], true)
                            .expect("extra pig spawns");
                        assert_ne!(game.server.next_entity, outer_next);

                        hurt(lp, 4);
                        let nested = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let _fault = GameEventFaultGuard::arm("sculk-nested-unwind");
                            game.tick_mob_sculk_events(lp);
                        }));
                        let nested_err =
                            nested.expect_err("nested tick_mob_sculk_events should unwind");
                        assert_eq!(
                            nested_err.downcast_ref::<&str>(),
                            Some(&"sculk-nested-unwind")
                        );
                        let restored = game
                            .server
                            .sculk
                            .active
                            .as_ref()
                            .expect("outer scope restored on nested unwind");
                        assert_eq!(restored.next_entity, outer_next);
                        assert_eq!(restored.listeners, outer_listeners);
                        assert!(game.server.sculk.pool.listeners.is_empty());
                        assert_eq!(game.server.sculk.pool.next_entity, 0);
                        assert!(game.server.sculk.pool.listeners.capacity() > 0);
                        assert!(game.server.sculk.mob_snapshot_scratch.is_empty());
                        assert!(game.server.sculk.mob_snapshot_scratch.capacity() > 0);

                        // Normal nested exit also preserves the exact outer scope.
                        hurt(lp, 5);
                        game.tick_mob_sculk_events(lp);
                        let after_normal = game
                            .server
                            .sculk
                            .active
                            .as_ref()
                            .expect("outer scope preserved on normal nested exit");
                        assert_eq!(after_normal.next_entity, outer_next);
                        assert_eq!(after_normal.listeners, outer_listeners);
                    });

                    // Normal top-level exit returns active to None and restores mob_snapshot_scratch.
                    assert!(game.server.sculk.active.is_none());
                    hurt(lp, 6);
                    game.tick_mob_sculk_events(lp);
                    assert!(game.server.sculk.active.is_none());
                    assert!(game.server.sculk.mob_snapshot_scratch.is_empty());
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn overwritten_shrieking_shrieker_still_responds_and_preserves_chest() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use std::sync::Arc;
        use sunrise_core::position::ChunkPos;
        use sunrise_level::chunk::Chunk;
        use sunrise_world::food::Difficulty;
        use sunrise_world::level::flags;

        with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                game.common.level_data.health_rules.difficulty = Difficulty::Normal;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _ = lp
                    .common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0));
                let default_shrieker = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_shrieker")
                    .unwrap();
                let mut shrieking_state = game
                    .pack
                    .assets
                    .registry
                    .state(default_shrieker)
                    .unwrap()
                    .clone();
                shrieking_state
                    .properties
                    .insert("shrieking".to_string(), "true".to_string());
                shrieking_state
                    .properties
                    .insert("can_summon".to_string(), "true".to_string());
                let shrieking = game.pack.assets.registry.id(&shrieking_state).unwrap();
                let chest = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:chest")
                    .unwrap();
                let pos = (1, 64, 1);

                lp.common
                    .lv
                    .world
                    .set(pos.0, pos.1, pos.2, shrieking)
                    .unwrap();
                game.sculk_sync_index(lp);
                game.sculk_entity(lp, pos).unwrap().warning_level = 1;
                game.server.audio_capture_active = true;
                game.server.pending_sounds.clear();

                // Overwrite the shrieking shrieker with a chest through set_block before sculk_sync_writes drains.
                assert!(game.native_set_block(
                    lp,
                    "minecraft:overworld",
                    [pos.0, pos.1, pos.2],
                    chest,
                    flags::UPDATE_ALL,
                ));
                assert!(matches!(
                    lp.common.lv.world.block_entities.get(&pos),
                    Some(BlockEntity::Chest(_))
                ));
                let chest_gen = lp.common.lv.world.block_entities.generation(&pos);
                assert!(chest_gen.is_some());

                game.sculk_sync_writes(lp);

                assert!(
                    game.server
                        .pending_sounds
                        .iter()
                        .any(|s| s.event == "minecraft:entity.warden.nearby_close"),
                    "overwritten shrieking shrieker must still trigger its warning response"
                );
                assert!(matches!(
                    lp.common.lv.world.block_entities.get(&pos),
                    Some(BlockEntity::Chest(_))
                ));
                assert_eq!(
                    lp.common.lv.world.block_entities.generation(&pos),
                    chest_gen
                );
                assert!(!lp.lv.sculk.index.contains(&pos));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn suppressed_write_over_shrieking_shrieker_skips_response_and_retires_row() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use std::sync::Arc;
        use sunrise_core::position::ChunkPos;
        use sunrise_level::chunk::Chunk;
        use sunrise_world::food::Difficulty;

        with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                game.common.level_data.health_rules.difficulty = Difficulty::Normal;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _ = lp
                    .common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0));
                let default_shrieker = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_shrieker")
                    .unwrap();
                let mut shrieking_state = game
                    .pack
                    .assets
                    .registry
                    .state(default_shrieker)
                    .unwrap()
                    .clone();
                shrieking_state
                    .properties
                    .insert("shrieking".to_string(), "true".to_string());
                shrieking_state
                    .properties
                    .insert("can_summon".to_string(), "true".to_string());
                let shrieking = game.pack.assets.registry.id(&shrieking_state).unwrap();
                let barrier = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:barrier")
                    .unwrap();
                let pos = (1, 64, 1);

                lp.common
                    .lv
                    .world
                    .set(pos.0, pos.1, pos.2, shrieking)
                    .unwrap();
                game.sculk_sync_index(lp);
                game.sculk_entity(lp, pos).unwrap().warning_level = 1;
                game.server.audio_capture_active = true;
                game.server.pending_sounds.clear();

                // Template barrier write (820 includes UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS).
                assert!(game.native_set_block(
                    lp,
                    "minecraft:overworld",
                    [pos.0, pos.1, pos.2],
                    barrier,
                    820,
                ));
                assert!(!lp.common.lv.world.watched_writes.is_empty());

                game.sculk_sync_writes(lp);

                assert!(
                    !game
                        .server
                        .pending_sounds
                        .iter()
                        .any(|s| s.event.starts_with("minecraft:entity.warden.")),
                    "suppressed write must not trigger a shrieker warning response"
                );
                assert!(
                    lp.common.lv.world.block_entities.get(&pos).is_none(),
                    "suppressed write must still retire the old shrieker row"
                );
                assert!(!lp.lv.sculk.index.contains(&pos));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn property_write_before_explicit_remove_does_not_recreate_sculk_sensor() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use std::sync::Arc;
        use sunrise_core::position::ChunkPos;
        use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;
        use sunrise_level::chunk::Chunk;
        use sunrise_world::level::flags;

        with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _ = lp
                    .common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0));
                let default_sensor = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_sensor")
                    .unwrap();
                let mut dry_state = game
                    .pack
                    .assets
                    .registry
                    .state(default_sensor)
                    .unwrap()
                    .clone();
                dry_state
                    .properties
                    .insert("waterlogged".to_string(), "false".to_string());
                let dry = game.pack.assets.registry.id(&dry_state).unwrap();
                let mut wet_state = dry_state;
                wet_state
                    .properties
                    .insert("waterlogged".to_string(), "true".to_string());
                let wet = game.pack.assets.registry.id(&wet_state).unwrap();
                let pos = (4, 64, 1);

                lp.common.lv.world.set(pos.0, pos.1, pos.2, dry).unwrap();
                game.sculk_sync_index(lp);
                let level = game.level(lp, "minecraft:overworld").unwrap();

                assert!(game.native_set_block(
                    lp,
                    "minecraft:overworld",
                    [pos.0, pos.1, pos.2],
                    wet,
                    flags::UPDATE_CLIENTS,
                ));
                assert!(!lp.common.lv.world.watched_writes.is_empty());

                let sensor_ref = game
                    .block_entity(lp, level, [pos.0, pos.1, pos.2])
                    .expect("sensor block entity");
                assert_eq!(game.block_entity_remove(lp, sensor_ref), Ok(()));
                assert!(lp.common.lv.world.block_entities.get(&pos).is_none());
                assert!(!lp.lv.sculk.index.contains(&pos));

                game.sculk_sync_writes(lp);

                assert!(
                    lp.common.lv.world.block_entities.get(&pos).is_none(),
                    "property write before explicit remove must not recreate the removed sensor"
                );
                assert!(!lp.lv.sculk.index.contains(&pos));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn strict_bulk_air_to_sensor_preserves_generation_and_indexes_listener() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use mod_api::{BlockEdit, BlockRun};
        use std::sync::Arc;
        use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
        use sunrise_level::chunk::Chunk;

        with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let sensor = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_sensor")
                    .unwrap();
                let pos = (2, 64, 1);
                let edit = BlockEdit {
                    palette: vec![sensor.try_into_api().unwrap()],
                    filters: vec![],
                    runs: vec![BlockRun {
                        x: pos.0,
                        y: pos.1,
                        z: pos.2,
                        block: 0,
                        height: 1,
                        surface: None,
                        only: None,
                    }],
                };

                let installed_gen = game.storage_scope(lp, |game, lp, _| {
                    assert_eq!(game.apply_block_edit(lp, &edit), Ok(1));
                    let generation = lp.common.lv.world.block_entities.generation(&pos);
                    assert!(generation.is_some());
                    game.sculk_entity(lp, pos).unwrap().last_frequency = 7;
                    (generation, true)
                });

                game.sculk_sync_writes(lp);

                assert_eq!(
                    lp.common.lv.world.block_entities.generation(&pos),
                    installed_gen
                );
                assert_eq!(game.sculk_entity(lp, pos).unwrap().last_frequency, 7);
                assert!(lp.lv.sculk.index.contains(&pos));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn air_to_dry_sensor_to_waterlogged_sensor_registers_listener() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;

        with_game_at(crate::prepared_test_root::prepared_root(&[]), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.sculk_prepare(lp);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let default_sensor = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_sensor")
                    .unwrap();
                let mut dry_state = game
                    .pack
                    .assets
                    .registry
                    .state(default_sensor)
                    .unwrap()
                    .clone();
                dry_state
                    .properties
                    .insert("waterlogged".to_string(), "false".to_string());
                let dry = game.pack.assets.registry.id(&dry_state).unwrap();
                let mut wet_state = dry_state;
                wet_state
                    .properties
                    .insert("waterlogged".to_string(), "true".to_string());
                let wet = game.pack.assets.registry.id(&wet_state).unwrap();
                let pos = (3, 64, 1);

                let watched = game.common.level_data.sculk_watched.clone();
                lp.common
                    .lv
                    .world
                    .set_watching(pos.0, pos.1, pos.2, dry, false, &watched)
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set_watching(pos.0, pos.1, pos.2, wet, false, &watched)
                    .unwrap();

                game.sculk_sync_writes(lp);

                assert!(matches!(
                    lp.common.lv.world.block_entities.get(&pos),
                    Some(BlockEntity::Sculk(e)) if e.kind == SculkKind::Sensor
                ));
                assert!(lp.lv.sculk.index.contains(&pos));
            });
        });
    }
}

#[cfg(test)]
impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn test_sculk_mut(&mut self) -> &mut SculkState {
        &mut self.server.sculk
    }
}

use sunrise_gameplay_common::game::tables::{GameItems as _, WorldTablesExt as _};

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(any(test, feature = "test-support"))]
pub mod standing_probe {
    /// A test's code run between two standing candidates, given the next candidate's index.
    pub type Probe = Box<
        dyn FnMut(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            usize,
        ),
    >;
    thread_local! {
        static PROBE: std::cell::RefCell<Option<Probe>> = const { std::cell::RefCell::new(None) };
    }

    /// Installs `probe` on this thread, returning the one it replaces; `None` removes it.
    pub fn install(probe: Option<Probe>) -> Option<Probe> {
        PROBE.replace(probe)
    }

    pub(in crate::game) fn take() -> Option<Probe> {
        PROBE.take()
    }

    pub(in crate::game) fn restore(probe: Probe) {
        PROBE.with_borrow_mut(|slot| {
            if slot.is_none() {
                *slot = Some(probe);
            }
        });
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod item_use_event_fixture {
    type RecordedEvent = (&'static str, [f64; 3], Option<sunrise_sim::mobs::Who>);
    thread_local! {
        pub static EVENTS: std::cell::RefCell<Vec<RecordedEvent>> = const { std::cell::RefCell::new(Vec::new()) };
        pub static RECORDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub fn record_event(
        event: &'static str,
        pos: [f64; 3],
        source: Option<sunrise_sim::mobs::Who>,
    ) {
        if RECORDING.get() {
            EVENTS.with(|events| events.borrow_mut().push((event, pos, source)));
        }
    }
}

#[cfg(test)]
mod index_order_tests {
    use super::*;

    #[test]
    fn two_chunks_discovered_in_one_pass_preserve_index_tick_order() {
        let active_catalyst = || {
            let mut e = SculkEntity::new(SculkKind::Catalyst);
            e.spreader.add_cursors(BlockPos::new(0, 64, 0), 5);
            BlockEntity::Sculk(Box::new(e))
        };
        let idle_sensor = || BlockEntity::Sculk(Box::new(SculkEntity::new(SculkKind::Sensor)));

        // Under both arrival orders the active set sorted by rank matches `index.iter()`.
        let chunk_a = [(1, 64, 1), (3, 64, 2)];
        let chunk_b = [(17, 64, 1), (19, 64, 2)];
        for arrival_order in [[chunk_a, chunk_b], [chunk_b, chunk_a]] {
            let mut entities = sunrise_level::block_entities::BlockEntities::default();
            let mut index = Index::default();
            entities.load_chunk(vec![
                (chunk_a[0], active_catalyst()),
                (chunk_a[1], idle_sensor()),
                (chunk_b[0], active_catalyst()),
                (chunk_b[1], active_catalyst()),
            ]);
            for chunk_blocks in arrival_order {
                for pos in chunk_blocks {
                    index.insert(pos);
                }
            }
            let expected: Vec<(i32, i32, i32)> = index
                .iter()
                .copied()
                .filter(|k| !matches!(entities.get(k), Some(BlockEntity::Sculk(e)) if e.idle()))
                .collect();
            let mut due = Vec::new();
            let mut idle = Vec::new();
            collect_due_sculk(
                &index,
                &entities,
                &FxHashSet::default(),
                |_, _| true,
                &mut due,
                &mut idle,
            );
            let actual: Vec<(i32, i32, i32)> = due.iter().map(|&(_, k, _)| k).collect();
            assert_eq!(actual, expected);
            assert!(idle.is_empty());
        }
    }

    #[test]
    fn dropped_item_ore_contacts_read_live_support_between_items_and_reuse_buffer() {
        use std::sync::Arc;
        use sunrise_level::{chunk::Chunk, world::World};

        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let ore = BlockStateId(1);
        let stone = BlockStateId(2);
        let redstone_ore = [false, true, false];
        world.set(1, 64, 1, ore).unwrap();
        world.set(2, 64, 1, ore).unwrap();
        world.set(3, 64, 1, stone).unwrap();

        let mut scratch = Vec::with_capacity(8);
        scratch.extend([
            [1.5, 65.0, 1.5], // rests on (1, 64, 1): ore -> triggers support changes
            [2.5, 65.0, 1.5], // rests on (2, 64, 1): replaced with stone before its turn
            [3.5, 65.0, 1.5], // rests on (3, 64, 1): replaced with ore before its turn
        ]);
        let cap_before = scratch.capacity();
        let mut attacked = Vec::new();
        step_dropped_item_contacts(
            &mut world,
            &mut scratch,
            |w, pos| {
                let s = w.block(pos[0], pos[1], pos[2]);
                redstone_ore.get(s.0 as usize).copied().unwrap_or(false)
            },
            |w, pos| {
                attacked.push(pos);
                if pos == [1, 64, 1] {
                    // Lighting the first ore changes the support blocks under both later items.
                    w.set(2, 64, 1, stone).unwrap();
                    w.set(3, 64, 1, ore).unwrap();
                }
            },
        );
        assert_eq!(attacked, vec![[1, 64, 1], [3, 64, 1]]);
        assert!(scratch.is_empty());
        assert_eq!(scratch.capacity(), cap_before);
    }

    #[test]
    fn index_rank_of_matches_insertion_order_across_removals_and_reinsertions() {
        let mut index = Index::default();
        assert!(index.is_empty());
        assert_eq!(index.rank_of(&(1, 64, 1)), None);
        index.insert((1, 64, 1));
        index.insert((2, 64, 2));
        index.insert((3, 64, 3));
        assert!(!index.is_empty());
        let r1 = index.rank_of(&(1, 64, 1)).unwrap();
        let r2 = index.rank_of(&(2, 64, 2)).unwrap();
        let r3 = index.rank_of(&(3, 64, 3)).unwrap();
        assert!(r1 < r2 && r2 < r3);
        index.remove(&(2, 64, 2));
        assert_eq!(index.rank_of(&(2, 64, 2)), None);
        index.insert((2, 64, 2));
        let r2_new = index.rank_of(&(2, 64, 2)).unwrap();
        assert!(r3 < r2_new);
        let mut keys = [(2, 64, 2), (3, 64, 3), (1, 64, 1)];
        keys.sort_unstable_by_key(|k| index.rank_of(k).unwrap());
        assert_eq!(keys, [(1, 64, 1), (3, 64, 3), (2, 64, 2)]);
    }

    #[test]
    fn retired_sculk_positions_prune_missing_block_entities_from_index() {
        use sunrise_level::block_entities::BlockEntities;
        let mut entities = BlockEntities::default();
        let mut index = Index::default();
        let pos = (4, 64, 4);
        entities.insert(
            pos,
            BlockEntity::Sculk(Box::new(SculkEntity::new(SculkKind::Shrieker))),
        );
        index.insert(pos);
        // Replacing the column with no shrieker block entity retires the position.
        entities.unload_column((0, 0));
        assert!(entities.has_retired_sculk());
        let retired: Vec<_> = entities.drain_retired_sculk().collect();
        for gone in retired {
            if !matches!(entities.get(&gone), Some(BlockEntity::Sculk(_))) {
                index.remove(&gone);
            }
        }
        assert!(!index.contains(&pos));
    }
}
