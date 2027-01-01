//! Mobs in the game loop: ticking with entity snapshots, natural and
//! chunk-generation spawning (`NaturalSpawner`), mob events (attacks,
//! breeding, conversions, drops), projectiles, player interactions
//! (feeding, shearing, milking, spawn eggs, throwing) and rendering.
#[path = "../../creatures/biome_facts.rs"]
pub mod biome_facts;
pub mod borrowed_tick;
pub mod breeding;
pub mod living_draw;
pub use living_draw::LivingFrame;
pub mod player_loot_entity;
pub mod projectile_targets;
#[allow(unused_imports)]
pub use projectile_targets::{NonMobHit, ProjectileHitInfo, TargetQuery};
#[allow(unused_imports)]
pub use sunrise_gameplay_common::projectile_world::ProjWorld;
pub mod pufferfish_player;
#[cfg(any(test, feature = "test-support"))]
pub mod render_fixture;
pub mod world_view;
#[allow(unused_imports)]
pub use super::api_values::TryIntoApi;
pub use super::{Dim, InteractTarget, view_vector};
pub use std::sync::Arc;
pub use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
#[allow(unused_imports)]
pub use sunrise_game_data::Result;
#[allow(unused_imports)]
pub use sunrise_items::{
    blocks::Fluid,
    items::{ItemStack, Items},
};
use sunrise_level::fast_hash::FxHashMap;
#[allow(unused_imports)]
pub use sunrise_sim::{
    crafting::Recipes,
    entities::arrows::EntityHit,
    health::{Attack, HurtSource, Hurting, Knock},
    mobs::{
        Damage, DamageKind, Mob, MobEvent, MobWorld, PlayerView, Seen, SpawnSetup, Species, Who,
        spawning::{self, BiomeFacts},
    },
    projectiles::{Hit, Projectile, ProjectileKind},
};

/// `AbstractArrow.onHitEntity` when `hurtOrSimulate` returned false.
/// An enderman that teleported (`projectileReceivesSideEffectsOnHit` is
/// false) leaves the arrow in flight. Every other refusal, including
/// `Shulker.hurtServer` while `isClosed()`, is
/// `deflect(ProjectileDeflection.REVERSE, entity, owner, false, 0.2)`.
pub fn arrow_miss(dodged: bool) -> EntityHit {
    if dodged {
        EntityHit::Dodged
    } else {
        EntityHit::Refused
    }
}

pub fn arrow_sound_name(sound: sunrise_sim::entities::arrows::ArrowSound) -> &'static str {
    use sunrise_sim::entities::arrows::ArrowSound;
    match sound {
        ArrowSound::Splash => "minecraft:entity.generic.splash",
        ArrowSound::HitGround => "minecraft:entity.arrow.hit",
        ArrowSound::CrossbowHit => "minecraft:item.crossbow.hit",
        ArrowSound::Extinguish => "minecraft:entity.generic.extinguish_fire",
        ArrowSound::TridentHitGround => "minecraft:item.trident.hit_ground",
        ArrowSound::TridentHit => "minecraft:item.trident.hit",
    }
}
pub type SpawnReason = sunrise_sim::mobs::spawn_rules::Reason;

/// Whether vanilla calls `finalizeSpawn` for a mob a spawn site makes, and with
/// which reason. The reason is vanilla's `EntitySpawnReason` at that site.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SpawnSite {
    /// Vanilla calls `finalizeSpawn` with this reason: `finalize_spawn` is told.
    Finalizing(SpawnReason),
    /// Vanilla creates the mob without `finalizeSpawn` (a breeding, a block's or
    /// an item's mob): the game finalizes it as before, and no mod is told.
    Plain,
    Raw,
}

pub mod death_source;
pub mod death_weapon;
#[allow(unused_imports)]
pub use death_source::death_hurt_source;

/// A dying entity whose items drop (`LivingDropsEvent`).
pub struct DyingDrops<'a> {
    pub entity: u32,
    pub kind: &'a str,
    /// The UUID of a dying player.
    pub player: Option<u128>,
    /// The death's source; none when no mod listens.
    pub source: Option<HurtSource<'a>>,
    /// Whether a player hurt it within 100 ticks.
    pub recently_hit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownCause {
    Infer,
    None,
    Attack,
    Entity(u32),
}

/// A queued mod sound and how it is delivered.
pub struct NativeSound {
    pub dimension: &'static str,
    pub sound: String,
    /// A direct holder, with or without a fixed broadcast radius.
    pub inline_range: Option<Option<f32>>,
    pub at: [f64; 3],
    pub source: i32,
    pub volume: f32,
    pub pitch: f32,
    pub seed: i64,
    /// The connection of a player who doesn't hear it, as
    /// `Level.playSound(except, ...)`.
    pub except: Option<u32>,
    /// The entity the sound follows (`ClientboundSoundEntityPacket`), sent
    /// from `at`, where it was when the mod queued the sound.
    pub entity: Option<i32>,
    /// True when queued from inside a `play_level_sound_at_*` listener so the tick flush validates
    /// and delivers the sound without re-dispatching level-sound listeners.
    pub skip_hooks: bool,
}

/// Shared state for the mob runs in one entity pass.
pub struct MobDrawFrame<'a> {
    pub living: LivingFrame<'a>,
    pub precheck: bool,
}

#[derive(Default)]
pub struct NormalActionFrame {
    pub events: std::collections::VecDeque<MobEvent>,
    pub broke: Vec<u32>,
    pub actor: Option<u32>,
}

impl NormalActionFrame {
    pub fn clear_keep_capacity(&mut self) {
        self.events.clear();
        self.broke.clear();
        self.actor = None;
    }
}

#[derive(Default)]
pub struct NormalMobActions {
    pub root: NormalActionFrame,
    pub nested: Vec<NormalActionFrame>,
}

impl NormalMobActions {
    pub fn new(events: Vec<MobEvent>) -> Self {
        Self {
            root: NormalActionFrame {
                events: events.into(),
                broke: Vec::new(),
                actor: None,
            },
            nested: Vec::new(),
        }
    }

    pub fn clear_keep_capacity(&mut self) {
        self.root.clear_keep_capacity();
        self.nested.clear();
    }

    pub fn reset_root_context(&mut self) {
        self.root.broke.clear();
        self.root.actor = None;
    }

    pub fn has_nested(&self) -> bool {
        !self.nested.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.root.events.is_empty() && self.nested.is_empty()
    }

    pub fn pop_step(&mut self) -> Option<(MobEvent, Option<u32>)> {
        loop {
            if let Some(frame) = self.nested.last_mut() {
                if let Some(event) = frame.events.pop_front() {
                    return Some((event, frame.actor));
                }
                self.nested.pop();
                continue;
            }
            return self
                .root
                .events
                .pop_front()
                .map(|event| (event, self.root.actor));
        }
    }

    pub fn active_broke_mut(&mut self) -> &mut Vec<u32> {
        if let Some(frame) = self.nested.last_mut() {
            &mut frame.broke
        } else {
            &mut self.root.broke
        }
    }

    pub fn push_nested(&mut self, actor: u32, events: Vec<MobEvent>) {
        self.nested.push(NormalActionFrame {
            events: events.into(),
            broke: Vec::new(),
            actor: Some(actor),
        });
    }
}

pub type GuestAction = (u32, u32, MobEvent);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSpan {
    pub normal: std::ops::Range<usize>,
    pub guest: std::ops::Range<usize>,
}

#[derive(Default)]
pub struct MobOutputLog {
    pub events: Vec<Option<MobEvent>>,
    pub guests: Vec<Option<GuestAction>>,
    pub spans: Vec<BatchSpan>,
    pub front: usize,
    pub actions: NormalMobActions,
    pub pushes: sunrise_sim::mobs::PendingPushes,
    delivering: bool,
}

impl MobOutputLog {
    pub fn is_empty(&self) -> bool {
        !self.has_batches() && self.pushes.is_empty()
    }

    pub fn has_batches(&self) -> bool {
        self.front < self.spans.len() || !self.actions.nested.is_empty()
    }

    pub fn has_front_span(&self) -> bool {
        self.front < self.spans.len()
    }

    pub fn is_delivering(&self) -> bool {
        self.delivering
    }

    pub fn append(&mut self, normal: &mut Vec<MobEvent>, guest: &mut Vec<GuestAction>) {
        if normal.is_empty() && guest.is_empty() {
            return;
        }
        let n_start = self.events.len();
        if !normal.is_empty() {
            self.events.reserve(normal.len());
            self.events.extend(normal.drain(..).map(Some));
        }
        let n_end = self.events.len();
        let g_start = self.guests.len();
        if !guest.is_empty() {
            self.guests.reserve(guest.len());
            self.guests.extend(guest.drain(..).map(Some));
        }
        let g_end = self.guests.len();
        self.spans.push(BatchSpan {
            normal: n_start..n_end,
            guest: g_start..g_end,
        });
    }

    pub fn append_owned(&mut self, mut normal: Vec<MobEvent>, mut guest: Vec<GuestAction>) {
        self.append(&mut normal, &mut guest);
    }

    pub fn pop_normal(&mut self) -> Option<MobEvent> {
        let span = self.spans.get_mut(self.front)?;
        while span.normal.start < span.normal.end {
            let idx = span.normal.start;
            span.normal.start += 1;
            if let Some(event) = self.events[idx].take() {
                return Some(event);
            }
        }
        None
    }

    pub fn pop_normal_step(&mut self) -> Option<(MobEvent, Option<u32>)> {
        loop {
            if let Some(frame) = self.actions.nested.last_mut() {
                if let Some(event) = frame.events.pop_front() {
                    return Some((event, frame.actor));
                }
                self.actions.nested.pop();
                continue;
            }
            return self
                .pop_normal()
                .map(|event| (event, self.actions.root.actor));
        }
    }

    pub fn pop_guest(&mut self) -> Option<GuestAction> {
        let span = self.spans.get_mut(self.front)?;
        while span.guest.start < span.guest.end {
            let idx = span.guest.start;
            span.guest.start += 1;
            if let Some(action) = self.guests[idx].take() {
                return Some(action);
            }
        }
        None
    }

    pub fn finish_front_span(&mut self) {
        self.actions.reset_root_context();
        if self.front < self.spans.len() {
            self.front += 1;
        }
        if !self.has_batches() {
            self.clear_drained_keep_capacity();
        }
    }

    pub fn clear_drained_keep_capacity(&mut self) {
        self.events.clear();
        self.guests.clear();
        self.spans.clear();
        self.front = 0;
        self.actions.clear_keep_capacity();
    }

    pub fn compact(&mut self) {
        if self.front >= self.spans.len() {
            self.events.clear();
            self.guests.clear();
            self.spans.clear();
            self.front = 0;
            if !self.actions.has_nested() {
                self.actions.clear_keep_capacity();
            }
            return;
        }
        if self.front == 0 && self.spans[0].normal.start == 0 && self.spans[0].guest.start == 0 {
            return;
        }
        let mut write_event = 0usize;
        let mut write_guest = 0usize;
        let mut write_span = 0usize;
        let span_count = self.spans.len();
        for read_span in self.front..span_count {
            let normal_range = self.spans[read_span].normal.clone();
            let guest_range = self.spans[read_span].guest.clone();
            let new_normal_start = write_event;
            for idx in normal_range {
                if self.events[idx].is_some() {
                    if write_event != idx {
                        self.events[write_event] = self.events[idx].take();
                    }
                    write_event += 1;
                }
            }
            let new_normal_end = write_event;
            let new_guest_start = write_guest;
            for idx in guest_range {
                if self.guests[idx].is_some() {
                    if write_guest != idx {
                        self.guests[write_guest] = self.guests[idx].take();
                    }
                    write_guest += 1;
                }
            }
            let new_guest_end = write_guest;
            // Always keep the front span even when empty because `actions.nested` may still be active.
            let keep = read_span == self.front
                || new_normal_start != new_normal_end
                || new_guest_start != new_guest_end;
            if keep {
                self.spans[write_span] = BatchSpan {
                    normal: new_normal_start..new_normal_end,
                    guest: new_guest_start..new_guest_end,
                };
                write_span += 1;
            }
        }
        self.events.truncate(write_event);
        self.guests.truncate(write_guest);
        self.spans.truncate(write_span);
        self.front = 0;
    }

    pub fn take_for_delivery(&mut self) -> Self {
        let mut taken = std::mem::take(self);
        taken.delivering = false;
        self.delivering = true;
        taken
    }

    pub fn merge_enqueued(&mut self, mut enqueued: Self) {
        debug_assert!(enqueued.actions.nested.is_empty());
        if enqueued.front < enqueued.spans.len() {
            for span in enqueued.spans.drain(enqueued.front..) {
                let n_start = self.events.len();
                let normal_len = span.normal.len();
                if normal_len != 0 {
                    self.events.reserve(normal_len);
                    for slot in &mut enqueued.events[span.normal] {
                        if let Some(event) = slot.take() {
                            self.events.push(Some(event));
                        }
                    }
                }
                let n_end = self.events.len();
                let g_start = self.guests.len();
                let guest_len = span.guest.len();
                if guest_len != 0 {
                    self.guests.reserve(guest_len);
                    for slot in &mut enqueued.guests[span.guest] {
                        if let Some(action) = slot.take() {
                            self.guests.push(Some(action));
                        }
                    }
                }
                let g_end = self.guests.len();
                if n_start != n_end || g_start != g_end {
                    self.spans.push(BatchSpan {
                        normal: n_start..n_end,
                        guest: g_start..g_end,
                    });
                }
            }
        }
        if !enqueued.pushes.is_empty() {
            self.pushes.append(enqueued.pushes);
        }
    }

    pub fn reinstall_after_delivery(&mut self, mut taken: Self) {
        self.delivering = false;
        taken.delivering = false;
        let enqueued = std::mem::take(self);
        if taken.has_batches() {
            taken.compact();
        } else {
            taken.clear_drained_keep_capacity();
        }
        if !enqueued.is_empty() {
            taken.merge_enqueued(enqueued);
        }
        *self = taken;
        self.delivering = false;
    }

    pub fn take_pushes(&mut self) -> sunrise_sim::mobs::PendingPushes {
        std::mem::take(&mut self.pushes)
    }

    pub fn restore_pushes(&mut self, pushes: sunrise_sim::mobs::PendingPushes) {
        if self.pushes.is_empty() {
            self.pushes = pushes;
        } else if !pushes.is_empty() {
            let incoming = std::mem::replace(&mut self.pushes, pushes);
            self.pushes.append(incoming);
        }
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.guests.clear();
        self.spans.clear();
        self.front = 0;
        self.actions.clear_keep_capacity();
        self.pushes = Default::default();
        self.delivering = false;
    }
}

/// Cached raw registration predicates for server `MobWorld` construction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobHookMask(u16);

impl MobHookMask {
    const MOB_HOOKS: u16 = 1 << 0;
    const GOAL_HOST: u16 = 1 << 1;
    const ANIMAL_TAME: u16 = 1 << 2;
    const LIVING_DESTROY_BLOCK: u16 = 1 << 3;
    const BABY_SPAWN: u16 = 1 << 4;

    pub fn poll() -> Self {
        let mut bits = 0u16;
        if [
            mod_api::HookId::EndermanAnger,
            mod_api::HookId::GazeDisguise,
            mod_api::HookId::EntityMobGriefing,
            mod_api::HookId::LivingVisibility,
            mod_api::HookId::LivingChangeTarget,
        ]
        .into_iter()
        .any(mod_api::__private::listened)
            || [
                mod_api::HookId::CanEntityDestroy,
                mod_api::HookId::BlockPathType,
                mod_api::HookId::AdjacentBlockPathType,
            ]
            .into_iter()
            .any(mod_api::__private::has_scoped_hook)
        {
            bits |= Self::MOB_HOOKS;
        }
        if [
            mod_api::HookId::RegisterGoals,
            mod_api::HookId::RegisterBehaviors,
        ]
        .into_iter()
        .any(mod_api::__private::has_scoped_hook)
            || mod_api::__private::listened(mod_api::HookId::LivingChangeTarget)
        {
            bits |= Self::GOAL_HOST;
        }
        if mod_api::__private::listened(mod_api::HookId::AnimalTame) {
            bits |= Self::ANIMAL_TAME;
        }
        if mod_api::__private::listened(mod_api::HookId::LivingDestroyBlock) {
            bits |= Self::LIVING_DESTROY_BLOCK;
        }
        if mod_api::__private::listened(mod_api::HookId::BabyEntitySpawn) {
            bits |= Self::BABY_SPAWN;
        }
        Self(bits)
    }

    pub const fn mob_hooks(self) -> bool {
        self.0 & Self::MOB_HOOKS != 0
    }

    pub const fn goal_host(self) -> bool {
        self.0 & Self::GOAL_HOST != 0
    }

    pub const fn animal_tame(self) -> bool {
        self.0 & Self::ANIMAL_TAME != 0
    }

    pub const fn living_destroy_block(self) -> bool {
        self.0 & Self::LIVING_DESTROY_BLOCK != 0
    }

    pub const fn baby_spawn(self) -> bool {
        self.0 & Self::BABY_SPAWN != 0
    }
}

/// Mob-system state owned by the game.
#[derive(Default)]
pub struct Creatures {
    /// Reusable kind-name buffer for `native_other_tick_alone`.
    pub tick_hooks: super::native_ticks::TickBuffers,
    /// The guests (by connection) whose `ServerPlayer.tick` a mod's Pre canceled this tick:
    /// every part of it skips them (game/network/lan_actions/tick.rs).
    pub canceled_players: Vec<u32>,
    /// Emptied event buffers kept for the next mob turn.
    pub event_buf_pool: Vec<Vec<MobEvent>>,
    /// Emptied guest-event buffers kept for the next mob turn.
    pub guest_buf_pool: Vec<Vec<GuestAction>>,
    pub arrow_hit_scratch: sunrise_sim::entities::arrows::ArrowHitScratch,
    pub deferred_hits: bool,
    /// When each player last put a parrot on a shoulder (`timeEntitySatOnShoulder`).
    pub shoulder_time: FxHashMap<[i32; 4], i64>, // LOOKUP
    /// Each level's custom spawners, built when the level opens and dropped on unload.
    pub custom_spawners: FxHashMap<super::Dim, mod_api::__private::CustomSpawners>, // LOOKUP
    /// True while `ask_level_sound` is running `play_level_sound_at_*` listeners so sounds emitted
    /// from inside a listener are not re-dispatched to level-sound hooks.
    pub asking_level_sound: bool,
    /// Cached raw mob-world hook subscription bits keyed by the active hook tables.
    pub mob_hook_mask: std::cell::Cell<Option<(mod_api::__private::HookTableKey, MobHookMask)>>,
}

impl Creatures {
    const BUF_POOL_CAP: usize = 64;

    pub fn take_event_buf(&mut self) -> Vec<MobEvent> {
        self.event_buf_pool.pop().unwrap_or_default()
    }

    pub fn recycle_event_buf(&mut self, mut buf: Vec<MobEvent>) {
        buf.clear();
        if buf.capacity() != 0 && self.event_buf_pool.len() < Self::BUF_POOL_CAP {
            self.event_buf_pool.push(buf);
        }
    }

    pub fn take_guest_buf(&mut self) -> Vec<GuestAction> {
        self.guest_buf_pool.pop().unwrap_or_default()
    }

    pub fn recycle_guest_buf(&mut self, mut buf: Vec<GuestAction>) {
        buf.clear();
        if buf.capacity() != 0 && self.guest_buf_pool.len() < Self::BUF_POOL_CAP {
            self.guest_buf_pool.push(buf);
        }
    }

    /// Returns the cached raw mob-world hook mask, recomputing when the active hook tables change.
    pub fn mob_hook_mask(&self) -> MobHookMask {
        let key = mod_api::__private::hook_table_key();
        if let Some((cached_key, mask)) = self.mob_hook_mask.get()
            && cached_key == key
        {
            return mask;
        }
        let mask = MobHookMask::poll();
        self.mob_hook_mask.set(Some((key, mask)));
        mask
    }
}
/// `Projectile.isPickable`: a projectile in `#minecraft:redirectable_projectile`
/// (a ghast's fireball and both wind charges) is pickable, so another
/// projectile's `ProjectileUtil.getEntityHitResult` can strike it
/// (`Projectile.onHit` then redirects it). `PICKABLE_PROJECTILE_IDS + j` is
/// `projectiles[j]` during `tick_projectiles`, below the dragon's reserved ids.
#[cfg(test)]
pub const PICKABLE_PROJECTILE_IDS: u32 = crate::game::dragon_common::SPECIAL - 0x10000;

/// The index of the projectile a `pickable_projectile_hitboxes` id stands for.
#[cfg(test)]
pub fn pickable_projectile_hit(id: u32) -> Option<usize> {
    (PICKABLE_PROJECTILE_IDS..crate::game::dragon_common::SPECIAL)
        .contains(&id)
        .then(|| (id - PICKABLE_PROJECTILE_IDS) as usize)
}

#[cfg(test)]
pub fn pickable_projectile_hitboxes_into(
    projectiles: &[(Vec3, Projectile)],
    alive: &[bool],
    skip: usize,
    tags: &sunrise_items::items::EntityTypeTags,
    out: &mut Vec<(Who, Aabb)>,
) {
    let redirectable = |q: &Projectile| {
        !q.stuck
            && tags.has_flag(
                q.entity_type(),
                sunrise_items::items::EntityTypeTags::REDIRECTABLE_PROJECTILE,
            )
    };
    out.clear();
    out.extend(
        projectiles
            .iter()
            .enumerate()
            .filter(|(j, (_, q))| *j != skip && alive[*j] && redirectable(q))
            .map(|(j, (pos, q))| {
                (
                    Who::Mob(PICKABLE_PROJECTILE_IDS + j as u32),
                    q.bounds_at(*pos),
                )
            }),
    );
}

#[cfg(test)]
pub fn pickable_projectile_hitboxes(
    projectiles: &[(Vec3, Projectile)],
    alive: &[bool],
    skip: usize,
    tags: &sunrise_items::items::EntityTypeTags,
) -> Vec<(Who, Aabb)> {
    let mut out = Vec::new();
    pickable_projectile_hitboxes_into(projectiles, alive, skip, tags, &mut out);
    out
}

#[inline(always)]
pub fn seen(
    m: &Mob,
    base: &sunrise_sim::store::base::EntityBase,
    synced: sunrise_sim::mobs::MobSyncedRef<'_>,
    rides: &dyn sunrise_sim::mobs::MobRides,
    player: Option<[i32; 4]>,
    items: &Items,
) -> Seen {
    m.seen(base, synced, rides, player, items)
}

/// Whether a mob a packet named may take the click: `mob_hit` skips a mob in
/// its death animation, the one the player rides (it shares the player's root
/// vehicle) and the camera entity the pick starts from, so a packet that names
/// one of those does nothing rather than reaching the feed, shear, leash or
/// name paths the pick path refuses.
pub fn named_mob_pickable(alive: bool, id: u32, riding: Option<u32>, camera: Option<u32>) -> bool {
    alive && Some(id) != riding && Some(id) != camera
}

/// What an entity drew on the GPU path: the skin frame's mark before its draws, and their
/// camera-relative bounds (`cull_skinned`).
pub type Skinned = Option<((usize, usize, u32), Option<(glam::Vec3, glam::Vec3)>)>;

/// What a block's `onProjectileHit` reads of the projectile that struck it:
/// a thrown projectile ([`ProjectileHitter::of`]) or a fishing bobber
/// (`FishingHook.onHitBlock` calls `Projectile.onHitBlock` too).
#[derive(Clone, Copy, Debug)]
pub struct ProjectileHitter {
    /// `Projectile.getOwner`.
    pub owner: Option<Who>,
    /// On a server, the guest (by connection) who owns it.
    pub guest: Option<u32>,
    /// An `AbstractArrow` (a target block resets after 20 ticks, not 8).
    pub arrow: bool,
    /// Its entity type, for `target_hit`'s projectile predicate.
    pub kind: &'static str,
    pub position: Vec3,
}
impl ProjectileHitter {
    /// What a block reads of projectile `p` standing at `position` (its base's).
    pub fn of(p: &Projectile, position: Vec3) -> Self {
        Self {
            owner: p.owner,
            guest: p.guest,
            arrow: p.arrow.is_some(),
            kind: p.entity_type(),
            position,
        }
    }
}

/// A spawn's setup on the mob turn `t`, whose base and synced slots the caller commits.
pub fn apply_setup(t: &mut sunrise_sim::mobs::MobTurn<'_>, setup: &SpawnSetup) {
    if setup.baby {
        t.mob.extra.age = -24000;
    }
    if setup.nausea {
        t.mob.add_effect(t.synced, "minecraft:nausea", 200, 0);
    }
    if setup.size > 0 {
        t.mob.extra.size = setup.size;
    }
    t.base.yaw = setup.yaw;
    t.mob.body_yaw = setup.yaw;
    t.mob.head_yaw = setup.yaw;
    t.base.velocity = Vec3::new(setup.velocity[0], setup.velocity[1], setup.velocity[2]);
    if let Some(h) = setup.health {
        t.synced.set_health(h);
    }
    if let Some(v) = setup.variant {
        t.mob.extra.variant = v;
    }
    if let Some(owner) = setup.owner_mob {
        t.mob.extra.counter2 = owner as i32;
    }
    if let Some(home) = setup.home {
        t.mob.extra.home = Some(home);
    }
    if let Some(life) = setup.life {
        t.mob.extra.egg_time = life;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OrbOrder {
    BeforeChild,
    AfterChild,
}

impl crate::game::CommonGame<'_> {
    /// Initializes sulfur cubes' missing attribute maps from defaults and saved attributes before applying body modifiers.
    pub fn init_sulfur_attribute_maps(&mut self, lp: &mut crate::game::CommonTurn) {
        for (_, m) in lp.lv.bodies.mobs.iter_mut() {
            if m.species() == sunrise_sim::mobs::Species::SulfurCube {
                sunrise_sim::mobs::finalize::attribute_map(m, self.motion.attributes());
            }
        }
    }
    /// Biome facts at a position for finalizeSpawn and variant rules.
    pub fn biome_facts(
        &self,
        lp: &crate::game::CommonTurn,
        biome_zoom: sunrise_core::biome::BiomeZoom,
        x: i32,
        y: i32,
        z: i32,
    ) -> BiomeFacts {
        biome_facts::biome_facts_in(
            &lp.lv.world,
            world_biomes!(self),
            biome_zoom,
            self.res.mob_data(),
            x,
            y,
            z,
        )
    }
    /// Default position for a summon command (3 blocks in front of the player).
    pub fn default_summon_position(&self, lp: &crate::game::CommonTurn) -> Result<[f64; 3]> {
        let p = lp.pl.player.as_ref().ok_or("no player yet")?;
        let d = view_vector(lp.pl.yaw, 0.0);
        Ok([
            p.position.x + d[0] * 3.0,
            p.position.y,
            p.position.z + d[2] * 3.0,
        ])
    }
}

pub trait CreaturesControlGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// The `mobs` command: nearby mobs with position, health and running goals.
    fn control_mobs(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        radius: f64,
    ) -> serde_json::Value {
        let center = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(Vec3::ZERO, |p| p.position);
        self.control_mobs_at(lp, radius, center)
    }
    fn control_mobs_at(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        radius: f64,
        center: Vec3,
    ) -> serde_json::Value {
        let list: Vec<serde_json::Value> = lp.common.lv.bodies.mobs
            .iter()
            .filter_map(|(key, m)| {
                Some((
                    m,
                    self.side_entity_base(lp, key)?,
                    self.side_mob_synced(lp, key)?,
                ))
            })
            .filter(|(m, base, _)| m.distance_sqr(base, center) <= radius * radius)
            .map(|(m, base, synced)| {
                let at = base.position();
                let mut state = serde_json::json!({
                    "id": base.id.get(),
                    "kind": m.kind.id,
                    "pos": [at.x, at.y, at.z],
                    "health": synced.health(),
                    "baby": m.is_baby(),
                    "target": m.ai.target.map(|t| format!("{t:?}")),
                    "goals": m.ai.goals.running_names(),
                    "held": m.extra.main_hand_id(),
                    "mount": self.side_entity_vehicle(lp, base.id.get()),
                    "rider": self.side_first_passenger(lp, base.id.get()),
                    // A player's input this tick, and whether it steers.
                    "ridden": m.rider.map(|r| r.steer),
                    "controlled": sunrise_sim::mobs::equine::controlled(m),
                    "saddled": m.extra.saddled(),
                    "enchants": sunrise_sim::mobs::gear::gear(m).map(|g| g.slots.iter().map(|s| s.iter().map(|(e, l)| format!("{e}:{l}")).collect::<Vec<_>>()).collect::<Vec<_>>()),
                    "ints": m.extra.ints,
                    "pois": [m.extra.home, m.extra.bed, m.extra.meeting],
                    "profession": m.extra.profession.index(),
                    "targets": m.ai.targets.running_names(),
                    "path": m.ai.nav.path.as_ref().map(|p| p.nodes.len() - p.next.min(p.nodes.len())),
                    "on_ground": base.flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                    "variant": m.extra.variant,
                    "color": m.extra.color,
                    "sheared": synced.species().and_then(|s| s.sheared()),
                    "burning": base.fire_ticks > 0,
                    "size": m.extra.size,
                    "leash": m.extra.leash.map(|h| format!("{h:?}")),
                    "tame": m.extra.tame,
                    // TamableAnimal.isInSittingPose, what this side draws: a server's client
                    // has only that bit of DATA_FLAGS_ID, never the saved order to sit.
                    "sitting": m.extra.sitting_pose,
                    "temper": if sunrise_sim::mobs::equine::is_equine(m.species()) {
                        sunrise_sim::mobs::equine::temper(m)
                    } else { i32::from(m.extra.variant3) },
                    "chested": synced.species().and_then(|s| s.chested()),
                });
                // Set apart: one json! with every key goes past the default macro recursion
                // limit, and sunrise-client can't raise it (#8169).
                state["head"] = m.extra.head_id().into();
                state["body"] = m.extra.body_id().into();
                state["warden"] = serde_json::json!(sunrise_sim::mobs::warden::describe(m));
                state["villager"] = serde_json::json!(sunrise_sim::mobs::villager::ext(m).map(|e| serde_json::json!({
                    "food_level": e.food_level,
                    "inventory": e.inventory.iter().map(|s| format!("{}x{}", s.count, s.item)).collect::<Vec<_>>(),
                    "gossips": e.gossips.len(),
                    "last_slept": e.last_slept,
                    "raid": e.raid,
                })));
                state["raider"] = serde_json::json!(sunrise_sim::mobs::raider::state(m).map(|s| serde_json::json!({
                    "raid": s.raid_id,
                    "wave": s.wave,
                    "leader": s.patrol_leader,
                    "patrolling": s.patrolling,
                    "patrol_target": s.patrol_target,
                    "vehicle": self.side_entity_vehicle(lp, base.id.get()),
                })));
                // Drawn seated (Entity.isPassenger).
                state["passenger"] = m.extra.passenger.into();
                state["guardian_beam"] = serde_json::json!(sunrise_sim::mobs::guardian::beam(m, 0.0));
                state
            })
            .collect();
        serde_json::json!({ "count": lp.common.lv.bodies.mobs.len(), "near": list, "projectiles": lp.common.lv.bodies.projectiles.len() })
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CreaturesControlGameExt1<'__sg> for G {}

impl crate::game::CommonGame<'_> {
    /// Highest motion-blocking (no leaves) block + 1 (Heightmap MOTION_BLOCKING_NO_LEAVES).
    pub fn motion_top(&self, lp: &crate::game::CommonTurn, x: i32, z: i32) -> i32 {
        self.motion_top_in(&lp.lv.world, lp.lv.dim(), x, z)
    }
    /// [`Self::motion_top`] in the loaded level `world` of `dim`.
    pub fn motion_top_in(
        &self,
        world: &sunrise_level::world::World,
        dim: Dim,
        x: i32,
        z: i32,
    ) -> i32 {
        let top = if dim == Dim::Nether { 127 } else { 319 };
        for y in (world.bottom_y()..=top).rev() {
            let f = self.res.facts().get(world.block(x, y, z));
            if (f.full_collision || f.fluid != Fluid::None) && !f.name.ends_with("leaves") {
                return y + 1;
            }
        }
        world.bottom_y()
    }
    /// `ServerLevel.getCurrentDifficultyAt` in the level in place.
    pub fn local_difficulty(
        &self,
        lp: &crate::game::CommonTurn,
        at: [f64; 3],
    ) -> spawning::LocalDifficulty {
        local_difficulty_in(
            &lp.lv.world,
            self.day_time(&lp.lv),
            self.level_data.health_rules,
            at,
        )
    }

    /// `Entity.igniteForSeconds` on the player in place; a mob's needs its synced slots, so the server's `with_mob_turn` runs it.
    pub fn ignite_player(&mut self, lp: &mut crate::game::CommonTurn, seconds: i32) -> Result<()> {
        if !lp.pl.creative
            && let Some(p) = lp.pl.player.as_mut()
        {
            p.ignite_for_ticks(seconds * 20)?;
        }
        Ok(())
    }

    /// The level as arrows see it, parameterized by side-owned hooks and owner table.
    pub fn arrow_scene_with<'s>(
        &'s self,
        lp: &'s crate::game::CommonTurn,
        rain: &'s dyn Fn(BlockPos) -> bool,
        mob_hooks: Option<&'s dyn sunrise_sim::mobs::MobHooks>,
        owners: &'s dyn sunrise_sim::entities::arrows::OwnerLookup,
    ) -> sunrise_sim::entities::arrows::ArrowScene<'s, 's> {
        sunrise_sim::entities::arrows::ArrowScene {
            world: &lp.lv.world,
            registry: self.pack.assets.registry,
            facts: self.res.facts(),
            collision: self.collision,
            fluids: &self.motion.fluids,
            loop_context: &self.loop_context,
            raining: rain,
            mob_griefing: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING),
            tnt_explodes: self
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES),
            mob_hooks,
            owners,
        }
    }

    /// Puts back the body of projectile `key` that stays alive after its entity hit: its key keeps its tick place.
    pub fn reinsert_continuing_projectile(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        key: sunrise_sim::store::key::EntityKey,
        projectile: Projectile,
    ) {
        if lp.lv.store.base(key).is_some() {
            lp.lv.bodies.projectiles.insert(key, projectile);
        }
    }

    /// Whether `contact` is the attacker's latest affected spear contact applied this tick.
    pub fn latest_stab_contact(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        attacker: u32,
        contact: usize,
    ) -> bool {
        let now = self.level_data.game_time;
        if let Some(key) = mod_api::EntityId::new(attacker)
            .and_then(|id| lp.lv.store.by_id(id))
            .and_then(|occupant| occupant.entity_key())
        {
            return lp.lv.bodies.record_stab_contact(key, now, contact);
        }
        if let Some(player) = lp
            .pl
            .player
            .as_mut()
            .filter(|p| p.entity_id as u32 == attacker)
        {
            return player.health.record_stab_contact(now, contact);
        }
        false
    }
    /// Shared peaceful-mode eligibility for spawn eggs.
    pub fn spawn_egg_allowed(&self, kind: &str) -> bool {
        self.ui.difficulty != 0
            || self
                .res
                .mob_types()
                .get(kind)
                .is_none_or(|t| t.allowed_in_peaceful())
    }
}

pub trait ModGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    fn handle_mob_events(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        mut events: Vec<MobEvent>,
    ) -> Result<()> {
        self.handle_mob_events_reusable(lp, &mut events)
    }

    fn handle_mob_events_reusable(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        events: &mut Vec<MobEvent>,
    ) -> Result<()> {
        self.side_handle_mob_events_reusable(lp, events)
    }

    /// `Level.isRainingAt` for arrows.
    fn arrow_rain<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
    ) -> impl Fn(BlockPos) -> bool + 'a {
        move |p: BlockPos| self.raining_at(lp, p)
    }

    /// `AgeableMob.mobInteract`: whether a click with `item` on `m` gets to
    /// the golden dandelion check (`canUseGoldenDandelion`, which a tadpole
    /// calls with `isBaby` true). A panda that is scared or on its back and an
    /// armadillo in its shell answer in their own `mobInteract` first.
    fn age_lock_takes(&self, m: &Mob, item: &str) -> bool {
        let species = m.species();
        let baby = if species == Species::Tadpole {
            true
        } else if sunrise_sim::mobs::finalize::ageable(species) {
            m.is_baby()
                && !(species == Species::Panda
                    && (sunrise_sim::mobs::panda::scared(m)
                        || sunrise_sim::mobs::panda::is_on_back(m)))
                && !(species == Species::Armadillo && sunrise_sim::mobs::armadillo::scared(m))
        } else {
            false
        };
        let cannot = self.items().entity_type_tags.has_bit(
            m.kind.flags.entity_tag_slot,
            sunrise_items::items::EntityTypeTags::CANNOT_BE_AGE_LOCKED,
        );
        sunrise_sim::mobs::ai::can_use_golden_dandelion(
            item,
            baby,
            m.extra.age_lock_particle_timer,
            cannot,
        )
    }
    /// The mob a normal interaction can reach: a packet's exact validated ID,
    /// or the crosshair's mob before its blocking shape.
    fn mob_interaction_target(
        &self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        target: Option<InteractTarget>,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        let vehicle = self.side_player_vehicle(lp);
        let (key, distance, _) = (match target {
            // The id the packet named, under the filters the crosshair pick
            // applies (`mob_hit`): a mob in its death animation is not clicked
            // by either path, so naming one in a packet must not reach the
            // feed, shear, leash or name paths either.
            Some(t) => self
                .side_entity_key_of_wire(lp, t.id as u32)
                .filter(|&key| {
                    let Some(synced) = self.side_mob_synced(lp, key) else {
                        return false;
                    };
                    let id = t.id as u32;
                    named_mob_pickable(
                        synced.alive(),
                        id,
                        vehicle,
                        self.side_live_remote_camera_id(),
                    ) && !self.side_is_pick_camera(lp, id)
                })
                .map(|key| (key, 0.0, [0.0; 3])),
            None => self.mob_hit(lp),
        })?;
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none()
            && !self.side_uses_stored_pick()
            && let Some(hit) = self.pick_unfiltered(lp)
            && let Some(eye) = self.eye_position(&lp.common)
        {
            let d = ((hit.point[0] - eye[0]).powi(2)
                + (hit.point[1] - eye[1]).powi(2)
                + (hit.point[2] - eye[2]).powi(2))
            .sqrt();
            if d < distance {
                return None;
            }
        }
        Some(key)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> ModGameExt1<'__sg> for G {}

/// `ThrownItemRenderer.submit` turns the item by `CameraRenderState.orientation`
/// (`Camera.setRotation`): the billboard's right and up axes are the camera's.
/// They stay continuous at pitch ±90, and in third-person front view they are
/// the turned-round camera's, not the player's.
pub fn thrown_item_axes(
    camera_type: sunrise_level::camera_math::CameraType,
    yaw: f32,
    pitch: f32,
) -> (glam::Vec3, glam::Vec3) {
    let orientation = super::camera_rotation(camera_type, yaw, pitch);
    (orientation * glam::Vec3::X, orientation * glam::Vec3::Y)
}
/// The four corners of the item billboard, in the order its UVs are laid out.
/// `ThrownItemRenderer` only scales and billboards it; the lift is
/// `item/generated`'s ground display transform, `translation [0, 2, 0]` of 16
/// units = 0.125 blocks, which is `0.125 * scale` == `0.5 * s`.
pub fn thrown_item_quad(
    at: glam::Vec3,
    right: glam::Vec3,
    up: glam::Vec3,
    scale: f32,
    lift: bool,
) -> [glam::Vec3; 4] {
    let s = 0.25 * scale;
    let rise = if lift { 0.5 * s } else { 0.0 };
    let centre = at + up * rise;
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|k| centre + right * k.0 * s + up * k.1 * s)
}
/// Whether vanilla draws the kind as `ThrownItemRenderer`'s item billboard, the
/// only ones that take that lift. Llama spit shares this quad but
/// `LlamaSpitRenderer` is a model, with its own offset, and a fireball's item
/// is drawn as the item model that carries the lift itself.
pub fn is_item_billboard(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::Snowball | ProjectileKind::Egg | ProjectileKind::EnderPearl
    )
}
/// `Bucketable.getBucketItemStack` and `getPickupSound` of a mob that a water
/// bucket picks up.
pub fn bucketable(species: Species) -> Option<(&'static str, &'static str)> {
    let fish = "minecraft:item.bucket.fill_fish";
    Some(match species {
        Species::Cod => ("minecraft:cod_bucket", fish),
        Species::Salmon => ("minecraft:salmon_bucket", fish),
        Species::Pufferfish => ("minecraft:pufferfish_bucket", fish),
        Species::TropicalFish => ("minecraft:tropical_fish_bucket", fish),
        Species::Tadpole => (
            "minecraft:tadpole_bucket",
            "minecraft:item.bucket.fill_tadpole",
        ),
        Species::Axolotl => (
            "minecraft:axolotl_bucket",
            "minecraft:item.bucket.fill_axolotl",
        ),
        _ => return None,
    })
}
#[allow(unused_imports)]
pub use sunrise_sim::health::{damage_type, melee, source_damage_type};
/// The instance a mob effect gives the player; `None` for a creative or
/// spectator player (`immune`) unless it is ambient (the nautilus's Breath).
pub fn mob_effect_instance(
    effect: &'static str,
    ticks: i32,
    amplifier: i32,
    ambient: bool,
    immune: bool,
) -> Option<sunrise_level::effects::EffectInstance> {
    if immune && !ambient {
        return None;
    }
    let id = effect.strip_prefix("minecraft:").unwrap_or(effect);
    let mut instance = sunrise_level::effects::EffectInstance::new(id, ticks, amplifier);
    instance.ambient = ambient;
    Some(instance)
}

#[cfg(any(test, feature = "test-support"))]
#[path = "mob_griefing_tests.rs"]
pub mod mob_griefing_tests;

#[cfg(test)]
pub mod local_sound_event_tests;

#[cfg(test)]
pub mod general_creature_tests;

/// Whether the killing blow's causing entity (`DamageSource.getEntity`) was a
/// mob, such as a tame wolf whose owner gets the kill credit.
pub fn killed_by_mob(m: &Mob) -> bool {
    m.last_damage
        .is_some_and(|(d, _)| matches!(d.attacker, Some(Who::Mob(_))))
}

/// `Animal.finalizeSpawnChildFromBreeding`'s player: the one who fed the
/// parent, or else the one who fed the partner (`getLoveCause`). `Some(None)`
/// is the host, `Some(Some(conn))` a guest. Both animals are spent.
/// `DyeColor.getMixedColor`: the colour of the crafting recipe that mixes
/// the two dyes, else one of the two picked at random.
pub fn dye_mix(
    context: &sunrise_world::native_load_context::LoopContext,
    recipes: &Recipes,
    random: &mut impl RandomSource,
    a: u8,
    b: u8,
) -> u8 {
    if let Some(mixed) = recipes.dye_color_mix(context, a, b) {
        return mixed;
    }
    if random.next_boolean() { a } else { b }
}

/// `Entity.getSoundSource` is hostile for `Monster` and for `Hoglin`, `Ghast`, `Phantom`, `Shulker` and `AbstractCubeMob`.
const HOSTILE_NON_MONSTERS: [sunrise_sim::mobs::Species; 6] = [
    sunrise_sim::mobs::Species::Hoglin,
    sunrise_sim::mobs::Species::Ghast,
    sunrise_sim::mobs::Species::Phantom,
    sunrise_sim::mobs::Species::Shulker,
    sunrise_sim::mobs::Species::Slime,
    sunrise_sim::mobs::Species::MagmaCube,
];

/// Whether a mob of `species` plays under the hostile sound source (a killer rabbit is hostile by variant).
pub fn hostile_species(species: sunrise_sim::mobs::Species) -> bool {
    sunrise_sim::mobs::ai::is_monster(species) || HOSTILE_NON_MONSTERS.contains(&species)
}

pub fn breeding_credit(
    mut take_love: impl FnMut(sunrise_sim::store::key::EntityKey) -> Option<Option<u32>>,
    parent: Option<sunrise_sim::store::key::EntityKey>,
    partner: Option<sunrise_sim::store::key::EntityKey>,
) -> Option<Option<u32>> {
    let from_parent = parent.and_then(&mut take_love);
    let from_partner = partner.and_then(&mut take_love);
    from_parent.or(from_partner)
}

#[cfg(test)]
pub mod shulker_arrow_tests;

#[cfg(test)]
pub mod damage_type_tests;

#[cfg(test)]
pub mod knockback_tests;

#[cfg(test)]
pub mod dye_mix_tests;

#[cfg(test)]
pub mod conversion_subscriber_tests;

#[cfg(test)]
pub mod living_drops_tests;

#[cfg(test)]
pub mod pickable_projectile_tests;

#[cfg(test)]
#[path = "rabbit_colour_tests.rs"]
pub mod rabbit_colour_tests;

/// `ServerLevel.getCurrentDifficultyAt` in `world`: the difficulty, the level's clock, and
/// the inhabited time and moon of the chunk at `at` (both 0 when it isn't loaded).
pub fn local_difficulty_in(
    world: &sunrise_level::world::World,
    day_time: i64,
    rules: sunrise_level::world::HealthRules,
    at: [f64; 3],
) -> spawning::LocalDifficulty {
    use sunrise_world::food::Difficulty;
    let base = match rules.difficulty {
        Difficulty::Peaceful => 0,
        Difficulty::Easy => 1,
        Difficulty::Normal => 2,
        Difficulty::Hard => 3,
    };
    let key = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
    let (inhabited, moon) = if world.chunks.contains_key(&key) {
        let phase = day_time.div_euclid(24000).rem_euclid(8) as usize;
        (
            world.inhabited.get(&key).copied().unwrap_or(0),
            spawning::MOON_BRIGHTNESS[phase],
        )
    } else {
        (0, 0.0)
    };
    spawning::LocalDifficulty::new(base, day_time, inhabited, moon)
}
#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_criterion_tests.rs"]
pub mod leash_without_item_criterion_tests;

#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_postbaseline_controls.rs"]
pub mod leash_without_item_postbaseline_controls;

pub mod knockback;

use crate::game::side_ops::mobs_creatures::MobsCreaturesSideGameExt as _;

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::side_ops::player::PlayerSideGameExt as _;

use crate::game::side_ops::presentation::PresentationSideGameExt as _;

use crate::game::tables::GameItems as _;

use crate::game::weather::WeatherGameExt as _;

use crate::game::pick_ray::PickRayGameExt1 as _;

#[cfg(test)]
mod mob_hook_mask_tests {
    use super::*;

    struct PathPart;
    #[mod_api::sunrise_part]
    impl mod_api::BlockPart for PathPart {
        fn block_path_type(
            &self,
            _: &dyn mod_api::LevelHost,
            _: &mut mod_api::BlockPathTypeEvent,
        ) -> Option<mod_api::PathType> {
            None
        }
    }

    struct GoalPart;
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for GoalPart {
        fn register_goals(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::RegisterGoalsEvent<'_, '_>,
        ) {
        }
    }

    struct FullHooksMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for FullHooksMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let stone = r.block_key("minecraft:stone");
            r.block_part(stone, PathPart);
            r.entity_part("minecraft:zombie", GoalPart);
        }
        fn animal_tame(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::AnimalTameEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
        fn living_destroy_block(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::LivingDestroyBlockEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
        fn baby_entity_spawn(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::BabyEntitySpawnEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
    }

    struct TargetOnlyMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for TargetOnlyMod {
        fn living_change_target(
            &self,
            _: &dyn mod_api::Host,
            _: &mut mod_api::LivingChangeTargetEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
    }

    #[test]
    fn mob_hook_mask_cache_invalidates_on_table_and_switch_changes() {
        let creatures = Creatures::default();
        let empty: mod_api::Mods = Vec::new().into();
        mod_platform::testing::with_mods(empty, || {
            mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
            let baseline = creatures.mob_hook_mask();
            assert_eq!(baseline, MobHookMask::poll());
            assert!(!baseline.mob_hooks());
            assert!(!baseline.goal_host());
            assert!(!baseline.animal_tame());
            assert!(!baseline.living_destroy_block());
            assert!(!baseline.baby_spawn());
            let initial_key = creatures.mob_hook_mask.get().unwrap().0;
            assert_eq!(creatures.mob_hook_mask(), baseline);

            let full: mod_api::Mods = vec![mod_api::ModEntry::new(
                "mob_mask_full",
                Box::new(FullHooksMod),
            )]
            .into();
            mod_platform::testing::with_mods(full.clone(), || {
                // Mods table swapped before parts installation: direct hooks refresh immediately.
                let before_parts = creatures.mob_hook_mask();
                assert_eq!(before_parts, MobHookMask::poll());
                assert!(!before_parts.mob_hooks());
                assert!(!before_parts.goal_host());
                assert!(before_parts.animal_tame());
                assert!(before_parts.living_destroy_block());
                assert!(before_parts.baby_spawn());
                let mods_only_key = creatures.mob_hook_mask.get().unwrap().0;
                assert_ne!(mods_only_key, initial_key);

                // Parts table swap refreshes scoped hooks even with the same mods table.
                mod_platform::__private::part_tests::install_parts_fixture(&full).unwrap();
                let with_parts = creatures.mob_hook_mask();
                assert_eq!(with_parts, MobHookMask::poll());
                assert!(with_parts.mob_hooks());
                assert!(with_parts.goal_host());
                assert!(with_parts.animal_tame());
                assert!(with_parts.living_destroy_block());
                assert!(with_parts.baby_spawn());
                let with_parts_key = creatures.mob_hook_mask.get().unwrap().0;
                assert_ne!(with_parts_key, mods_only_key);

                // Switching a mod bumps `mods_switched()` and invalidates the cached key.
                assert!(mod_api::__private::set_mod_enabled("mob_mask_full", false));
                let after_disable = creatures.mob_hook_mask();
                assert_eq!(after_disable, MobHookMask::poll());
                let disabled_key = creatures.mob_hook_mask.get().unwrap().0;
                assert_ne!(disabled_key, with_parts_key);

                assert!(mod_api::__private::set_mod_enabled("mob_mask_full", true));
                let after_enable = creatures.mob_hook_mask();
                assert_eq!(after_enable, MobHookMask::poll());
                assert_ne!(creatures.mob_hook_mask.get().unwrap().0, disabled_key);
            });

            // Restoring an empty parts table and switching to a target-only mod updates both bits.
            mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
            let target_only: mod_api::Mods = vec![mod_api::ModEntry::new(
                "mob_mask_target",
                Box::new(TargetOnlyMod),
            )]
            .into();
            mod_platform::testing::with_mods(target_only, || {
                let target_mask = creatures.mob_hook_mask();
                assert_eq!(target_mask, MobHookMask::poll());
                assert!(target_mask.mob_hooks());
                assert!(target_mask.goal_host());
                assert!(!target_mask.animal_tame());
                assert!(!target_mask.living_destroy_block());
                assert!(!target_mask.baby_spawn());
            });

            let restored = creatures.mob_hook_mask();
            assert_eq!(restored, MobHookMask::poll());
            assert_eq!(restored, baseline);
        });
    }
}

#[cfg(test)]
mod mob_output_log_tests {
    use super::*;

    fn jump(mob: u32) -> MobEvent {
        MobEvent::Jump { mob }
    }

    fn jump_mob(event: MobEvent) -> u32 {
        match event {
            MobEvent::Jump { mob } => mob,
            other => panic!("unexpected mob event: {other:?}"),
        }
    }

    #[test]
    fn append_omits_doubly_empty_preserves_fifo_and_source_capacity() {
        let mut log = MobOutputLog::default();
        assert!(log.is_empty());
        assert!(!log.has_batches());
        assert!(!log.has_front_span());

        let mut normal = Vec::with_capacity(8);
        let mut guest = Vec::with_capacity(8);
        let normal_cap = normal.capacity();
        let guest_cap = guest.capacity();
        log.append(&mut normal, &mut guest);
        assert!(log.is_empty());
        assert!(log.spans.is_empty());
        assert_eq!(normal.capacity(), normal_cap);
        assert_eq!(guest.capacity(), guest_cap);

        normal.push(jump(1));
        normal.push(jump(2));
        guest.push((10, 100, jump(11)));
        log.append(&mut normal, &mut guest);
        assert!(normal.is_empty());
        assert!(guest.is_empty());
        assert_eq!(normal.capacity(), normal_cap);
        assert_eq!(guest.capacity(), guest_cap);

        guest.push((20, 200, jump(21)));
        guest.push((20, 201, jump(22)));
        log.append(&mut normal, &mut guest);
        log.append_owned(vec![jump(3)], Vec::new());
        assert_eq!(log.spans.len(), 3);
        assert!(log.has_front_span());

        assert_eq!(log.pop_normal().map(jump_mob), Some(1));
        assert_eq!(log.pop_normal().map(jump_mob), Some(2));
        assert!(log.pop_normal().is_none());
        let (conn, mob, ev) = log.pop_guest().unwrap();
        assert_eq!((conn, mob, jump_mob(ev)), (10, 100, 11));
        assert!(log.pop_guest().is_none());
        log.finish_front_span();

        assert!(log.pop_normal().is_none());
        let (conn, mob, ev) = log.pop_guest().unwrap();
        assert_eq!((conn, mob, jump_mob(ev)), (20, 200, 21));
        let (conn, mob, ev) = log.pop_guest().unwrap();
        assert_eq!((conn, mob, jump_mob(ev)), (20, 201, 22));
        assert!(log.pop_guest().is_none());
        log.finish_front_span();

        assert_eq!(log.pop_normal().map(jump_mob), Some(3));
        assert!(log.pop_normal().is_none());
        assert!(log.pop_guest().is_none());
        log.finish_front_span();

        assert!(log.is_empty());
        assert!(!log.has_front_span());
        assert_eq!(log.front, 0);
        assert!(log.events.is_empty() && log.guests.is_empty() && log.spans.is_empty());
    }

    #[test]
    fn pop_normal_step_prioritizes_nested_and_finish_clears_context_keeping_capacity() {
        let mut log = MobOutputLog::default();
        log.append_owned(vec![jump(1), jump(2)], Vec::new());
        log.append_owned(vec![jump(3)], Vec::new());

        log.actions.root.actor = Some(9);
        log.actions.active_broke_mut().push(42);
        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (1, Some(9)));
        assert_eq!(log.actions.active_broke_mut().as_slice(), &[42]);

        log.actions.push_nested(77, vec![jump(10), jump(11)]);
        assert!(log.actions.has_nested());
        log.actions.active_broke_mut().push(88);
        assert_eq!(log.actions.root.broke.as_slice(), &[42]);

        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (10, Some(77)));
        assert_eq!(log.actions.active_broke_mut().as_slice(), &[88]);

        log.actions.push_nested(78, vec![jump(12)]);
        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (12, Some(78)));
        assert!(log.actions.active_broke_mut().is_empty());

        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (11, Some(77)));
        assert_eq!(log.actions.active_broke_mut().as_slice(), &[88]);

        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (2, Some(9)));
        assert!(!log.actions.has_nested());
        assert_eq!(log.actions.active_broke_mut().as_slice(), &[42]);
        assert!(log.pop_normal_step().is_none());

        let events_cap = log.events.capacity();
        let spans_cap = log.spans.capacity();
        let broke_cap = log.actions.root.broke.capacity();
        assert!(events_cap > 0 && spans_cap > 0 && broke_cap > 0);

        log.finish_front_span();
        assert_eq!(log.actions.root.actor, None);
        assert!(log.actions.root.broke.is_empty());
        assert_eq!(log.front, 1);

        let (ev, actor) = log.pop_normal_step().unwrap();
        assert_eq!((jump_mob(ev), actor), (3, None));
        log.finish_front_span();
        assert!(log.is_empty());
        assert_eq!(log.events.capacity(), events_cap);
        assert_eq!(log.spans.capacity(), spans_cap);
        assert_eq!(log.actions.root.broke.capacity(), broke_cap);

        let mut actions = NormalMobActions::new(vec![jump(50), jump(51)]);
        actions.root.actor = Some(5);
        assert!(!actions.is_empty());
        assert_eq!(
            actions.pop_step().map(|(e, a)| (jump_mob(e), a)),
            Some((50, Some(5)))
        );
        actions.push_nested(6, vec![jump(60)]);
        assert_eq!(
            actions.pop_step().map(|(e, a)| (jump_mob(e), a)),
            Some((60, Some(6)))
        );
        assert_eq!(
            actions.pop_step().map(|(e, a)| (jump_mob(e), a)),
            Some((51, Some(5)))
        );
        assert!(actions.pop_step().is_none());
        assert!(actions.is_empty());
    }

    #[test]
    fn delivery_reinstall_compacts_preserves_unentered_and_merges_enqueued() {
        let mut log = MobOutputLog::default();
        log.append_owned(
            vec![jump(1), jump(2)],
            vec![(1, 10, jump(101)), (1, 11, jump(102))],
        );
        log.append_owned(vec![jump(3), jump(4)], vec![(2, 20, jump(201))]);
        log.append_owned(vec![jump(5)], vec![(3, 30, jump(301))]);
        log.pushes.push(7, Vec3::new(1.0, 0.0, 0.0));

        let mut taken = log.take_for_delivery();
        assert!(log.is_delivering());
        assert!(!taken.is_delivering());
        assert!(log.is_empty());

        assert_eq!(taken.pop_normal_step().map(|(e, _)| jump_mob(e)), Some(1));
        assert_eq!(taken.pop_normal_step().map(|(e, _)| jump_mob(e)), Some(2));
        assert!(taken.pop_normal_step().is_none());
        let (c, m, e) = taken.pop_guest().unwrap();
        assert_eq!((c, m, jump_mob(e)), (1, 10, 101));
        let (c, m, e) = taken.pop_guest().unwrap();
        assert_eq!((c, m, jump_mob(e)), (1, 11, 102));
        taken.finish_front_span();

        taken.actions.root.actor = Some(55);
        taken.actions.root.broke.push(55);
        assert_eq!(
            taken.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((3, Some(55)))
        );
        taken.actions.push_nested(88, vec![jump(880), jump(881)]);
        assert_eq!(
            taken.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((880, Some(88)))
        );

        log.append_owned(vec![jump(6)], vec![(4, 40, jump(401))]);
        log.pushes.push(8, Vec3::new(0.0, 1.0, 0.0));
        assert!(log.is_delivering());

        log.reinstall_after_delivery(taken);
        assert!(!log.is_delivering());
        assert_eq!(log.front, 0);
        assert_eq!(log.events.len(), 3);
        assert_eq!(log.guests.len(), 3);
        assert_eq!(
            log.spans,
            vec![
                BatchSpan {
                    normal: 0..1,
                    guest: 0..1,
                },
                BatchSpan {
                    normal: 1..2,
                    guest: 1..2,
                },
                BatchSpan {
                    normal: 2..3,
                    guest: 2..3,
                },
            ]
        );
        assert!(!log.pushes.is_empty());

        assert_eq!(
            log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((881, Some(88)))
        );
        assert_eq!(
            log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((4, Some(55)))
        );
        assert!(log.pop_normal_step().is_none());
        assert_eq!(log.actions.root.broke.as_slice(), &[55]);
        let (c, m, e) = log.pop_guest().unwrap();
        assert_eq!((c, m, jump_mob(e)), (2, 20, 201));
        assert!(log.pop_guest().is_none());
        log.finish_front_span();

        assert_eq!(
            log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((5, None))
        );
        let (c, m, e) = log.pop_guest().unwrap();
        assert_eq!((c, m, jump_mob(e)), (3, 30, 301));
        log.finish_front_span();

        assert_eq!(
            log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((6, None))
        );
        let (c, m, e) = log.pop_guest().unwrap();
        assert_eq!((c, m, jump_mob(e)), (4, 40, 401));
        log.finish_front_span();

        assert!(!log.has_batches());
        assert!(!log.is_empty());
        let old_pushes = log.take_pushes();
        assert!(log.is_empty());
        log.pushes.push(9, Vec3::new(0.0, 0.0, 1.0));
        log.restore_pushes(old_pushes);
        assert!(!log.pushes.is_empty());
        log.clear();
        assert!(log.is_empty());

        // Preserves an empty front span across compaction while nested actions are active.
        let mut nested_log = MobOutputLog::default();
        nested_log.append_owned(vec![jump(1)], Vec::new());
        nested_log.append_owned(vec![jump(2)], Vec::new());
        let mut nested_taken = nested_log.take_for_delivery();
        assert_eq!(
            nested_taken.pop_normal_step().map(|(e, _)| jump_mob(e)),
            Some(1)
        );
        nested_taken.actions.push_nested(99, vec![jump(990)]);
        nested_log.reinstall_after_delivery(nested_taken);
        assert_eq!(
            nested_log.spans,
            vec![
                BatchSpan {
                    normal: 0..0,
                    guest: 0..0,
                },
                BatchSpan {
                    normal: 0..1,
                    guest: 0..0,
                },
            ]
        );
        assert_eq!(
            nested_log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((990, Some(99)))
        );
        assert!(nested_log.pop_normal_step().is_none());
        nested_log.finish_front_span();
        assert_eq!(
            nested_log.pop_normal_step().map(|(e, a)| (jump_mob(e), a)),
            Some((2, None))
        );
        nested_log.finish_front_span();
        assert!(nested_log.is_empty());
    }

    #[test]
    fn warmed_delivery_cycles_zero_alloc() {
        let mut log = MobOutputLog::default();
        let mut normal = Vec::with_capacity(4);
        let mut guest = Vec::with_capacity(4);

        let run_cycle =
            |log: &mut MobOutputLog, normal: &mut Vec<MobEvent>, guest: &mut Vec<GuestAction>| {
                normal.push(jump(1));
                normal.push(jump(2));
                guest.push((7, 70, jump(71)));
                log.append(normal, guest);
                normal.push(jump(3));
                log.append(normal, guest);

                let mut taken = log.take_for_delivery();
                let mut normal_seen = 0u32;
                let mut guest_seen = 0u32;
                while taken.has_front_span() {
                    while taken.pop_normal_step().is_some() {
                        normal_seen += 1;
                    }
                    while taken.pop_guest().is_some() {
                        guest_seen += 1;
                    }
                    taken.finish_front_span();
                }
                log.reinstall_after_delivery(taken);
                (normal_seen, guest_seen)
            };

        assert_eq!(run_cycle(&mut log, &mut normal, &mut guest), (3, 1));
        assert_eq!(run_cycle(&mut log, &mut normal, &mut guest), (3, 1));

        let (totals, allocs) = sunrise_threads::allocation_count::measure(|| {
            let mut total_normal = 0u32;
            let mut total_guest = 0u32;
            for _ in 0..8 {
                let (n, g) = run_cycle(&mut log, &mut normal, &mut guest);
                total_normal += n;
                total_guest += g;
            }
            (total_normal, total_guest)
        });
        assert_eq!(totals, (24, 8));
        assert_eq!(allocs, 0);

        let (resumed, compact_allocs) = sunrise_threads::allocation_count::measure(|| {
            normal.push(jump(1));
            normal.push(jump(2));
            guest.push((7, 70, jump(71)));
            log.append(&mut normal, &mut guest);
            normal.push(jump(3));
            log.append(&mut normal, &mut guest);

            let mut taken = log.take_for_delivery();
            let mut normal_seen = u32::from(taken.pop_normal_step().is_some());
            log.reinstall_after_delivery(taken);

            let mut taken = log.take_for_delivery();
            let mut guest_seen = 0u32;
            while taken.has_front_span() {
                while taken.pop_normal_step().is_some() {
                    normal_seen += 1;
                }
                while taken.pop_guest().is_some() {
                    guest_seen += 1;
                }
                taken.finish_front_span();
            }
            log.reinstall_after_delivery(taken);
            (normal_seen, guest_seen)
        });
        assert_eq!(resumed, (3, 1));
        assert_eq!(compact_allocs, 0);
    }
}
