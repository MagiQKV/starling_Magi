//! Fishing: `FishingRodItem.use` (cast / reel in), the `FishingHook` body and its `gameplay/fishing` catch.
use crate::game::loot_facts::{level_id_for_loan, loot_operands};
use crate::game::server_side::{
    ServerTurn,
    level_loan::LevelLoanScope,
    loot_rolls::{RollFailure, Subject},
};
use mod_api::EntityId;
use std::sync::Arc;
#[cfg(test)]
use sunrise_core::geometry::Aabb;
use sunrise_core::{
    geometry::{Vec3, trig},
    identifier::Identifier,
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use sunrise_gameplay_common::game::commands_common::{CommandsCommonGameExt2 as _, Target};
use sunrise_gameplay_common::game::creatures::ProjectileHitter;
#[cfg(test)]
use sunrise_gameplay_common::game::fishing_common::inside_medium;
use sunrise_gameplay_common::game::fishing_common::{
    Hook, HookMedium, SIZE, State, bite_impulse, bounds, rebound, synchronized_seed,
};
use sunrise_gameplay_common::game::item_abilities::ItemAbilitiesGameExt1 as _;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::advancements::EntityView;
use sunrise_sim::mobs::{Who, mob_synced_ref};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    classes_generated::FishingHookC,
    cold::ColdBase,
    entity_store::{EntityStore, FamilyBody, ServerEdit},
    key::EntityKey,
    occupant::ServerOccupant,
    owner::EntityOwner,
    synced::{
        effects_server::{EFFECT_LATCH_HOOK_BITING, EFFECT_LATCH_HOOK_ENTITY},
        write::slot_value,
    },
};
use sunrise_world::loot::access::{LootFacts, LootOps, LootParam, LootStreams, ParamSet};
use sunrise_world::loot::{LootAbilityTool, LootToolAccess, eval};
use {
    sunrise_items::blocks::Fluid, sunrise_items::items::ItemStack,
    sunrise_level::collisions::SceneCollisions, sunrise_level::particle_options::ParticleType,
    sunrise_level::random_source,
};

#[path = "fishing/impact.rs"]
pub(in crate::game) mod impact;

/// The table a catch rolls where no mod's fishing medium names one.
pub const FISHING_TABLE: &str = "minecraft:gameplay/fishing";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) enum EntityCollision {
    Hooked,
    Deflected { first: bool, rot: f32 },
}

/// A hook's synced datum the server writes, and `onSyncedDataUpdated` then runs.
enum HookData {
    Biting(bool),
    HookedEntity(Option<u32>),
}
/// `catchingFish`'s wait for a fish: vanilla's 100 to 600 ticks, or a medium's `[min, max]`, less Lure, unclamped.
pub(in crate::game::server_side) fn lure_wait(
    random: &mut impl RandomSource,
    range: Option<[i32; 2]>,
    lure: i32,
) -> i32 {
    let (min, span) = match range {
        None => (100, 501),
        Some([min, max]) => {
            let min = min.max(1);
            (min, max.max(min) - min + 1)
        }
    };
    (min + random.next_int_bound(span).unwrap_or(0)).saturating_sub(lure)
}
/// Mods' table ids already warned about, so each malformed or missing one warns once.
pub static WARNED_TABLES: std::sync::Mutex<Vec<(&'static str, String)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
pub(in crate::game::server_side) fn segment_entry(
    start: Vec3,
    end: Vec3,
    bounds: Aabb,
) -> Option<f64> {
    let min = bounds.min_position();
    let max = bounds.max_position();
    let start = [start.x, start.y, start.z];
    let min = [min.x, min.y, min.z];
    let max = [max.x, max.y, max.z];
    if (0..3).all(|axis| start[axis] >= min[axis] && start[axis] < max[axis]) {
        return None;
    }
    let delta = [end.x - start[0], end.y - start[1], end.z - start[2]];
    let mut entry: f64 = 0.0;
    let mut exit: f64 = 1.0;
    for axis in 0..3 {
        if delta[axis] == 0.0 {
            if start[axis] < min[axis] || start[axis] > max[axis] {
                return None;
            }
            continue;
        }
        let a = (min[axis] - start[axis]) / delta[axis];
        let b = (max[axis] - start[axis]) / delta[axis];
        entry = entry.max(a.min(b));
        exit = exit.min(a.max(b));
        if entry > exit {
            return None;
        }
    }
    (entry <= 1.0 && exit >= 0.0).then_some(entry)
}
/// `ProjectileUtil.computeMargin`: the hook's target-box margin grows to 0.3 blocks over its first eight ticks.
#[cfg(test)]
pub(in crate::game::server_side) fn entity_hit_margin(tick_count: i32) -> f64 {
    f64::from((tick_count - 2).clamp(0, 6)) / 20.0
}
#[cfg(test)]
pub(in crate::game::server_side) fn first_entity_hit(
    start: Vec3,
    end: Vec3,
    margin: f64,
    targets: impl IntoIterator<Item = (u32, Aabb)>,
) -> Option<(u32, Vec3)> {
    let mut hit = None;
    let mut hit_at = f64::INFINITY;
    for (id, target_bounds) in targets {
        if let Some(at) = segment_entry(
            start,
            end,
            target_bounds.inflate(Vec3::new(margin, margin, margin)),
        ) && at < hit_at
        {
            hit = Some((
                id,
                Vec3::new(
                    start.x + (end.x - start.x) * at,
                    start.y + (end.y - start.y) * at,
                    start.z + (end.z - start.z) * at,
                ),
            ));
            hit_at = at;
        }
    }
    hit
}
/// `FishingHook.pullEntity`: add a tenth of the vector from the hook to its owner.
pub(in crate::game::server_side) fn pull_hooked(velocity: Vec3, hook: Vec3, owner: Vec3) -> Vec3 {
    Vec3::new(
        velocity.x + (owner.x - hook.x) * 0.1,
        velocity.y + (owner.y - hook.y) * 0.1,
        velocity.z + (owner.z - hook.z) * 0.1,
    )
}

/// `FishingHook`'s constructor and `Projectile.updateRotation` read the current velocity.
pub(in crate::game::server_side) fn hook_rotation(v: Vec3) -> [f32; 2] {
    let atan2 = sunrise_core::geometry::trig::atan2_degrees;
    [atan2(v.x, v.z), atan2(v.y, v.horizontal_distance())]
}

/// `FishingHook` constructor's three independent triangle draws.
pub(in crate::game::server_side) fn cast_velocity(
    y_sin: f32,
    y_cos: f32,
    dir_y: f32,
    random: &mut impl RandomSource,
) -> Vec3 {
    let v = Vec3::new(f64::from(-y_sin), f64::from(dir_y), f64::from(-y_cos));
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    Vec3::new(
        v.x * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.y * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.z * (0.6 / len + random.triangle(0.5, 0.0103365)),
    )
}

/// A harness random seeded as the oracle's `new Random(seed)`.
fn seeded_random(seed: i64) -> LegacyRandom {
    let mut random = random_source::create();
    random.set_seed(seed);
    random
}

/// The hook's own random; a live hook always has one.
fn hook_random(lp: &mut ServerTurn, key: EntityKey) -> &mut EntityRandom {
    lp.common
        .lv
        .store
        .random_mut(key)
        .expect("a live hook has its random")
}

/// `LootContextParamSets.FISHING`: the hook is THIS_ENTITY, the rod the TOOL, its owner the attacking entity.
struct FishingRoll<'a> {
    table: &'a str,
    origin: Vec3,
    rod: &'a ItemStack,
    this: &'a Subject,
    attacker: Option<&'a Subject>,
    luck: f32,
}

fn roll_fishing(
    game: &mut crate::game::ServerGame<'_>,
    lp: &ServerTurn,
    loan: &mut RandomLoan,
    roll: &FishingRoll<'_>,
) -> Result<Vec<ItemStack>, RollFailure> {
    let mut operands = loot_operands(game, lp).ok_or(RollFailure::NoTables)?;
    let (items, scope) = (operands.items, operands.entity_scope());
    let generation = items.loot_generation();
    let table = Identifier::parse(roll.table)
        .ok()
        .and_then(|id| generation.table_id(&id))
        .ok_or(RollFailure::UnknownTable)?;
    let this = roll.this.reads(scope).ok_or(RollFailure::Subject)?;
    let attacker = roll
        .attacker
        .map(|subject| subject.reads(scope).ok_or(RollFailure::Subject))
        .transpose()?;
    let set = ParamSet::default()
        .with(LootParam::Origin)
        .with(LootParam::ThisEntity)
        .with(LootParam::Tool);
    let set = if attacker.is_some() {
        set.with(LootParam::AttackingEntity)
    } else {
        set
    };
    let facts = LootFacts {
        set,
        origin: Some(roll.origin),
        this: Some(this.facts()),
        interacting: None,
        target: None,
        attacker: attacker.as_ref().map(|reads| reads.facts()),
        direct_attacker: None,
        last_damage_player: None,
        damage: None,
        tool: Some(roll.rod as &dyn LootToolAccess),
        tool_extra: Some(roll.rod as &dyn LootAbilityTool),
        explosion_radius: None,
        block: None,
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: roll.luck,
    };
    let (reads, mut pool, mut effects, caps) = operands.split();
    eval::roll_root(
        generation,
        table,
        LootStreams::Level {
            level: &mut loan.random,
            sequences: &mut pool,
        },
        LootOps {
            facts: &facts,
            reads: &reads,
            items: &caps,
            dynamic: None,
            effects: &mut effects,
        },
    )
    .map(|rolled| rolled.stacks)
    .map_err(RollFailure::Loot)
}

impl crate::game::ServerGame<'_> {
    /// `FishingHook.retrieve`'s `LootTable.getRandomItems` on the level random lent for it, or the table's sequence.
    fn roll_fishing_loot(
        &mut self,
        lp: &mut ServerTurn,
        roll: &FishingRoll<'_>,
    ) -> Result<Vec<ItemStack>, RollFailure> {
        let level = level_id_for_loan(self, lp).ok_or(RollFailure::NotLoaded)?;
        let mut scope = LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level)
            .map_err(|error| RollFailure::Loan(format!("{error:?}")))?;
        let rolled = scope.run(|game, lp, loan| roll_fishing(game, &*lp, loan, roll));
        let settled = scope.finish();
        settled.map_err(|fault| RollFailure::Loan(format!("{fault:?}")))?;
        rolled.map_err(|fault| RollFailure::Loan(format!("{fault:?}")))?
    }
    /// Admits a cast hook to the level with the random its constructor and shot drew from.
    pub(in crate::game) fn spawn_fishing_hook(
        &mut self,
        lp: &mut ServerTurn,
        base: EntityBase,
        own_random: LegacyRandom,
        hook: Hook,
    ) -> Option<EntityKey> {
        let footprint = bounds(base.position());
        let body = FamilyBody::for_kind(base.kind);
        let cold = ColdBase::with_random(EntityRandom::own(own_random));
        crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            footprint,
            body,
            &[],
            true,
            |bodies, key| {
                bodies.hooks.insert(key, hook);
            },
        )
    }
    /// The hook the acting player cast: the one whose `Projectile.getOwner` is them.
    fn own_hook_key(&self, lp: &ServerTurn) -> Option<EntityKey> {
        let owner = self.own_profile_uuid(lp)?;
        self.common.own_hook(&lp.common, owner).map(|(key, _)| key)
    }
    /// The player a hook belongs to: the host or a guest, by `Projectile.getOwner`'s UUID.
    fn hook_owner(&self, lp: &ServerTurn, owner: &EntityOwner) -> Option<Target> {
        self.target_by_uuid(lp, owner.uuid())
            .filter(|target| matches!(target, Target::Player | Target::Guest(_)))
    }
    /// Publishes the hook's position, motion, rotation, ground flag and fall distance to the store.
    fn sync_hook_pose(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        pos: Vec3,
        vel: Vec3,
        (yaw, pitch): (f32, f32),
        on_ground: bool,
        fall_distance: f64,
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_rotation(yaw, pitch);
            actor.set_on_ground(on_ground);
            actor.set_fall_distance(fall_distance);
        }
    }
    /// Takes the hook out of the level (`Entity.discard`).
    fn discard_fishing_hook(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let _id = base.id.wire() as u32;
        let mut edit = self.edit_server(lp);
        edit.remove(key, RemovalReason::Discarded);
        drop(edit);
        lp.common.lv.bodies.hooks.remove(key);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            _id,
            "minecraft:fishing_bobber",
            Some("discarded")
        );
    }
    /// A harness hook's base: the next entity id and a fixed UUID.
    fn harness_hook_base(&mut self, at: Vec3) -> Option<EntityBase> {
        let id = EntityId::new(self.take_entity_id())?;
        Some(EntityBase::new(
            id,
            mod_api::__private::entity_types::FISHING_BOBBER,
            [0, 0, 0, 1],
            at,
            DEFAULT_MAX_AIR,
        ))
    }
    /// Run real `catchingFish` states for the vanilla differential harness.
    pub(in crate::game::server_side) fn fishing_tick_reference(
        &mut self,
        lp: &mut ServerTurn,
    ) -> Vec<serde_json::Value> {
        self.level_data.weather.raining = false;
        let mut rows = Vec::new();
        let at = Vec3::new(0.5, 400.0, 0.5);
        for seed in [0_i64, 1, 42, 123456789, -1] {
            for phase in 0..5 {
                let Some(base) = self.harness_hook_base(at) else {
                    continue;
                };
                let Some(key) =
                    self.spawn_fishing_hook(lp, base, seeded_random(seed), Hook::remote(at))
                else {
                    continue;
                };
                let Some(mut hook) = lp.common.lv.bodies.hooks.remove(key) else {
                    continue;
                };
                hook.nibble = if phase == 4 { 2 } else { 0 };
                hook.time_until_lured = if phase == 1 { 2 } else { 0 };
                hook.time_until_hooked = match phase {
                    2 => 3,
                    3 => 1,
                    _ => 0,
                };
                hook.fish_angle = 12.5;
                let mut vel = Vec3::ZERO;
                self.catching_fish(lp, &mut hook, key, (at, &mut vel), [0, 400, 0]);
                rows.push(serde_json::json!({
                    "seed": seed, "phase": phase, "nibble": hook.nibble,
                    "lured": hook.time_until_lured, "hooked": hook.time_until_hooked,
                    "angle_bits": hook.fish_angle.to_bits() as i32, "next": hook_random(lp, key).next_long(),
                }));
                self.discard_fishing_hook(lp, key);
            }
        }
        rows
    }
    /// Exercise the actual rod-use path with a table without a named sequence.
    pub(in crate::game::server_side) fn fishing_fallback_reference(
        &mut self,
        lp: &mut ServerTurn,
    ) -> Vec<serde_json::Value> {
        let rod = ItemStack {
            item: Arc::from("minecraft:fishing_rod"),
            count: 1,
            damage: 0,
            extra: None,
        };
        let mut rows = Vec::new();
        for seed in [0_i64, 1, 42, 123456789, -1] {
            let position = lp
                .common
                .pl
                .player
                .as_ref()
                .expect("harness player")
                .position;
            let Some(base) = self.harness_hook_base(position) else {
                break;
            };
            let mut hook = Hook::remote(position);
            hook.nibble = 10;
            hook.owner_ref = self.own_profile_uuid(lp).map(EntityOwner::new);
            self.spawn_fishing_hook(lp, base, seeded_random(seed), hook);
            let bodies = &lp.common.lv.bodies;
            let items_before: Vec<EntityKey> = bodies.items.iter().map(|(key, _)| key).collect();
            let orbs_before: Vec<EntityKey> = bodies.orbs.iter().map(|(key, _)| key).collect();
            lp.common.lv.world.random.get_mut().set_seed(seed);
            self.use_fishing_rod(lp, &rod);
            let bodies = &lp.common.lv.bodies;
            let items: Vec<_> = bodies
                .items
                .iter()
                .filter(|(key, _)| !items_before.contains(key))
                .map(|(_, item)| item.stack.item.to_string())
                .collect();
            let xp: Vec<_> = bodies
                .orbs
                .iter()
                .filter(|(key, _)| !orbs_before.contains(key))
                .map(|(_, orb)| orb.value)
                .collect();
            rows.push(serde_json::json!({
                "seed": seed, "level_next": lp.common.lv.world.random.get_mut().next_long(), "items": items, "xp": xp,
            }));
        }
        rows
    }
    /// Exercise `FishingHook.tick` in a still-water block on the server.
    pub(in crate::game::server_side) fn fishing_bobbing_reference(
        &mut self,
        lp: &mut ServerTurn,
    ) -> Vec<serde_json::Value> {
        let old_position = lp.common.pl.player.as_ref().unwrap().position;
        let block = [
            old_position.x.floor() as i32,
            300,
            old_position.z.floor() as i32,
        ];
        let old_block = lp.common.lv.world.block(block[0], block[1], block[2]);
        let water = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:water")
            .unwrap();
        self.level_set(lp, block, water).unwrap();
        assert_eq!(
            lp.common.lv.world.block(block[0], block[1], block[2]),
            water,
            "bobbing fixture water not placed"
        );
        let x = f64::from(block[0]) + 0.5;
        let z = f64::from(block[2]) + 0.5;
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(x, 300.0, z - 2.0);
        let old_offhand = lp.common.pl.offhand.replace(ItemStack {
            item: Arc::from("minecraft:fishing_rod"),
            count: 1,
            damage: 0,
            extra: None,
        });
        self.level_data.weather.raining = false;
        let mut rows = Vec::new();
        let at = Vec3::new(x, 300.5, z);
        for seed in [0_i64, 1, 42, 123456789, -1] {
            let Some(base) = self.harness_hook_base(at) else {
                break;
            };
            let mut hook = Hook::remote(at);
            hook.state = State::Bobbing;
            hook.nibble = 0;
            hook.owner_ref = self.own_profile_uuid(lp).map(EntityOwner::new);
            let Some(key) = self.spawn_fishing_hook(lp, base, seeded_random(seed), hook) else {
                continue;
            };
            self.sync_hook_pose(
                lp,
                key,
                at,
                Vec3::new(0.1, 0.03, -0.2),
                (0.0, 0.0),
                false,
                0.0,
            );
            self.tick_hook_body(lp, key)
                .expect("the bobbing hook ticks");
            let velocity = lp
                .common
                .lv
                .store
                .base(key)
                .expect("bobbing hook removed")
                .velocity;
            let nibble = lp
                .common
                .lv
                .bodies
                .hooks
                .get(key)
                .expect("bobbing hook removed")
                .nibble;
            rows.push(serde_json::json!({
                "seed": seed,
                "vx": velocity.x.to_bits() as i64, "vy": velocity.y.to_bits() as i64,
                "vz": velocity.z.to_bits() as i64, "nibble": nibble, "next": hook_random(lp, key).next_long(),
            }));
            self.discard_fishing_hook(lp, key);
        }
        // The client must take the same block hit before moving as the server, or it slides back on the next update.
        let stone = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        self.level_set(lp, block, stone).unwrap();
        for (case, motion) in [
            Vec3::new(0.2, -0.4, 0.1),
            Vec3::new(-0.2, -0.4, 0.1),
            Vec3::new(0.0, -0.6, -0.2),
        ]
        .into_iter()
        .enumerate()
        {
            let mut state = (
                Vec3::new(x, 301.1, z),
                motion,
                State::Flying,
                Default::default(),
            );
            let mut random = seeded_random(0);
            for tick in 0..5 {
                state = self.client_hook_step(lp, 1, None, false, state, &mut random, None);
                rows.push(serde_json::json!({
                    "case": case, "tick": tick,
                    "position": [state.0.x - f64::from(block[0]), state.0.y, state.0.z - f64::from(block[2])],
                    "motion": [state.1.x, state.1.y, state.1.z],
                }));
            }
        }
        lp.common.pl.offhand = old_offhand;
        lp.common.pl.player.as_mut().unwrap().position = old_position;
        self.level_set(lp, block, old_block).unwrap();
        rows
    }
    /// Whether `stack` holds a cast line as a rod does (`fishing_rod_cast`).
    fn casts(&self, lp: &ServerTurn, stack: &ItemStack) -> bool {
        self.stack_can_perform(
            lp,
            stack,
            sunrise_gameplay_common::game::item_abilities::ability::FISHING_ROD_CAST,
            self.is_rod(stack),
        )
    }
    /// `FishingHook.shouldStopFishing`: a hand still holds a casting stack.
    pub(in crate::game::server_side) fn holds_rod(&self, lp: &ServerTurn) -> bool {
        self.common
            .held(&lp.common)
            .is_some_and(|s| self.casts(lp, s))
            || lp
                .common
                .pl
                .offhand
                .as_ref()
                .is_some_and(|s| self.casts(lp, s))
    }
    /// `FishingRodItem.use`.
    pub fn use_fishing_rod(&mut self, lp: &mut ServerTurn, stack: &ItemStack) -> bool {
        if !self.is_rod(stack) {
            return false;
        }
        let own_hook = self.own_hook_key(lp);
        // The mods hear a server player's cast or reel-in first.
        if lp.common.pl.player.is_some()
            && let (Some(uuid), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            )
        {
            let state = match own_hook.and_then(|key| lp.common.lv.bodies.hooks.get(key)) {
                None => 0,
                Some(h) if matches!(h.state, State::Hooked(_)) => 4,
                Some(h) if h.nibble > 0 => 2,
                Some(_) => 3,
            };
            let mut cancel = false;
            self.native_player_fish(lp, uuid, &name, state, &mut cancel);
            if cancel {
                return true;
            }
        }
        let Some((pos, eye_height)) = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| (p.position, p.dimensions.eye_height))
        else {
            return false;
        };
        let at = [pos.x, pos.y, pos.z];
        if own_hook.is_some() {
            let damage = self.retrieve_hook(lp, stack);
            self.damage_held(lp, damage);
            let pitch = 0.4 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 0.8);
            self.server_play_sound("minecraft:entity.fishing_bobber.retrieve", at, 1.0, pitch);
            // A rod that broke during retrieval is now an empty ItemStack, whose use-effects component is absent.
            if let Some(rod) = self.common.held(&lp.common).cloned() {
                self.use_vibration(lp, &rod, "minecraft:item_interact_finish");
            }
        } else {
            let pitch = 0.4 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 0.8);
            self.server_play_sound("minecraft:entity.fishing_bobber.throw", at, 0.5, pitch);
            let (yaw, pitch) = (lp.common.pl.yaw, lp.common.pl.pitch);
            let (y_sin, y_cos, dir_y) = cast_direction(yaw, pitch);
            let eye_y = pos.y + f64::from(eye_height);
            // snapTo(x, getEyeY(), z): the hook's feet start at the owner's eye.
            let start = Vec3::new(
                pos.x - f64::from(y_sin) * 0.3,
                eye_y,
                pos.z - f64::from(y_cos) * 0.3,
            );
            // FishingRodItem samples lure time, then luck, from the fisher's stream.
            let shooter = self.own_entity_id(lp) as u32;
            let lure = self.entity_enchantment_value(
                lp,
                stack,
                shooter,
                "minecraft:player",
                "minecraft:fishing_time_reduction",
                0.0,
            );
            let lure = ((if lure < 0.0 { 0.0 } else { lure }) * 20.0) as i32;
            let luck = (self.entity_enchantment_value(
                lp,
                stack,
                shooter,
                "minecraft:player",
                "minecraft:fishing_luck_bonus",
                0.0,
            ) as i32)
                .max(0);
            // The hook's own random (`Entity.random`), then its UUID, then the shot's triangle draws.
            let mut random = random_source::entity();
            let uuid = sunrise_sim::save::insecure_uuid(&mut random);
            let mut hook = Hook::remote(start);
            let v = cast_velocity(y_sin, y_cos, dir_y, &mut random);
            let [hook_yaw, hook_pitch] = hook_rotation(v);
            hook.yaw = hook_yaw;
            hook.pitch = hook_pitch;
            // Projectile.shoot ends with yRotO = getYRot(), xRotO = getXRot().
            hook.previous_yaw = hook_yaw;
            hook.previous_pitch = hook_pitch;
            hook.luck = luck;
            hook.lure = lure;
            hook.owner_ref = self.own_profile_uuid(lp).map(EntityOwner::new);
            let id =
                EntityId::new(self.take_entity_id()).expect("take_entity_id mints non-zero ids");
            let mut base = EntityBase::new(
                id,
                mod_api::__private::entity_types::FISHING_BOBBER,
                uuid,
                start,
                DEFAULT_MAX_AIR,
            );
            base.velocity = v;
            base.yaw = hook_yaw;
            base.pitch = hook_pitch;
            self.spawn_fishing_hook(lp, base, random, hook);
            // FishingRodItem.use counts a cast, not a reel-in.
            self.award_stat(lp, "used", &stack.item, 1);
            self.use_vibration(lp, stack, "minecraft:item_interact_start");
        }
        self.swing_arm(lp);
        true
    }
    /// `FishingHook.retrieve`: the rod damage it costs.
    pub fn retrieve_hook(&mut self, lp: &mut ServerTurn, rod: &ItemStack) -> u32 {
        let Some(key) = self.own_hook_key(lp) else {
            return 0;
        };
        let Some(hook) = lp.common.lv.bodies.hooks.remove(key) else {
            return 0;
        };
        let Some(base) = lp.common.lv.store.base(key) else {
            return 0;
        };
        let (id, pos) = (base.id.get(), base.position());
        let damage = self.retrieve_hook_extracted(lp, rod, &hook, key, id, pos);
        self.discard_fishing_hook(lp, key);
        damage
    }
    /// `pullEntity` on the entity `id` the hook holds; whether it was an item.
    fn pull_hooked_entity(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        hook: Vec3,
        owner: Vec3,
    ) -> bool {
        let Some(at) = EntityId::new(id).and_then(|entity| lp.common.lv.store.by_id(entity)) else {
            return false;
        };
        match at {
            ServerOccupant::Entity(key) => {
                let Some(velocity) = lp.common.lv.store.base(key).map(|b| b.velocity) else {
                    return false;
                };
                // The change is made outside the item's tick, so its velocity comparison cannot request the sync.
                let item = lp.common.lv.bodies.items.contains(key);
                let mut edit = self.edit_server(lp);
                if item {
                    edit.request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                }
                if let Some((mut actor, _)) = edit.turn_view(key) {
                    actor.set_velocity(pull_hooked(velocity, hook, owner));
                }
                item
            }
            ServerOccupant::Player(_) => {
                if let Some(pl) = lp
                    .common
                    .pl
                    .player
                    .as_mut()
                    .filter(|pl| pl.entity_id as u32 == id)
                {
                    pl.velocity = pull_hooked(pl.velocity, hook, owner);
                } else {
                    // A guest: their server copy moves when the tick ends.
                    let d = Vec3::new(owner.x - hook.x, owner.y - hook.y, owner.z - hook.z);
                    self.server.hook_pulls.push((
                        lp.lv.hub_level(),
                        id,
                        Vec3::new(d.x * 0.1, d.y * 0.1, d.z * 0.1),
                    ));
                }
                false
            }
        }
    }
    pub fn retrieve_hook_extracted(
        &mut self,
        lp: &mut ServerTurn,
        rod: &ItemStack,
        hook: &Hook,
        key: EntityKey,
        id: u32,
        pos: Vec3,
    ) -> u32 {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return 0;
        };
        let owner = p.position;
        let mut damage = 0;
        if let Some(hooked_id) = hook.hooked_in() {
            let hooked_item = self.pull_hooked_entity(lp, hooked_id, pos, owner);
            // CriteriaTriggers.FISHING_ROD_HOOKED for any hooked entity type.
            let hooked_key = EntityId::new(hooked_id)
                .and_then(|entity| lp.common.lv.store.by_id(entity))
                .and_then(|at| at.entity_key());
            let hooked = hooked_key
                .and_then(|hooked| {
                    let mob = lp.common.lv.bodies.mobs.get(hooked)?;
                    let base = lp.common.lv.store.base(hooked)?;
                    let synced = mob_synced_ref(&lp.common.lv.store, hooked)?;
                    Some(self.mob_entity(lp, mob, base, synced))
                })
                .or_else(|| {
                    let kind = if lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .is_some_and(|pl| pl.entity_id as u32 == hooked_id)
                    {
                        Some("minecraft:player".to_owned())
                    } else {
                        self.entity_kind_for_who(lp, Who::Mob(hooked_id))
                    }?;
                    Some(EntityView {
                        kind,
                        position: [pos.x, pos.y, pos.z],
                        ..Default::default()
                    })
                });
            if let Some(hooked) = hooked {
                self.trigger_fishing_rod_hooked(lp, rod, &hooked, &[]);
            }
            // The reeled-in player's own client pulls itself on this event.
            self.lan_entity_event(lp, id as i32, 31, [pos.x, pos.y, pos.z]);
            // `hookedIn instanceof ItemEntity ? 3 : 5`.
            damage = if hooked_item { 3 } else { 5 };
        } else if hook.nibble > 0 {
            // `withLuck(this.luck + owner.getLuck())`: the rod's Luck of the Sea plus the owner's luck attribute.
            let owner_luck = lp
                .common
                .pl
                .player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:luck").ok())
                .unwrap_or(0.0) as f32;
            let luck = hook.luck as f32 + owner_luck;
            // Check against current tables because a reload may have added or removed the table.
            let table = hook
                .medium
                .as_ref()
                .and_then(|m| self.medium_table(m.mod_id, m.loot_table.as_deref()?));
            let table = table.as_deref().unwrap_or(FISHING_TABLE);
            let this = Subject::Store { key, baby: false };
            let attacker = self.loot_subject(lp, Target::Player);
            let roll = FishingRoll {
                table,
                origin: pos,
                rod,
                this: &this,
                attacker: attacker.as_ref(),
                luck,
            };
            let mut caught = match self.roll_fishing_loot(lp, &roll) {
                Ok(stacks) => stacks,
                Err(error) => {
                    log::error!("fishing loot {table}: {error}");
                    return damage;
                }
            };
            // ItemFishedEvent may change the catch, rod damage, or cancel rewards.
            let mut rod_damage = if hook.ground.on_ground { 2 } else { 1 };
            if let Some(player) = self.server.players.actor_uuid()
                && mod_api::__private::listened(mod_api::HookId::ItemFished)
            {
                let fished = mod_api::ItemFished::from(mod_api::__private::built::ItemFished {
                    hook: id,
                    position: [pos.x, pos.y, pos.z],
                });
                let mut cancel = false;
                let entity_id = self.own_entity_id(lp);
                self.native_item_fished(
                    lp,
                    player,
                    entity_id,
                    &fished,
                    &mut caught,
                    &mut rod_damage,
                    &mut cancel,
                );
                if cancel {
                    return rod_damage.max(0) as u32;
                }
            }
            // CriteriaTriggers.FISHING_ROD_HOOKED: the hook itself is the entity.
            let bobber = EntityView {
                kind: "minecraft:fishing_bobber".into(),
                position: [pos.x, pos.y, pos.z],
                on_ground: hook.ground.on_ground,
                fishing_open_water: Some(hook.open_water),
                ..Default::default()
            };
            self.trigger_fishing_rod_hooked(lp, rod, &bobber, &caught);
            for item in caught.iter().cloned() {
                let fish = self
                    .common
                    .res
                    .items()
                    .item_tags
                    .get("minecraft:fishes")
                    .is_some_and(|tags| tags.contains(&*item.item));
                let (dx, dy, dz) = (owner.x - pos.x, owner.y - pos.y, owner.z - pos.z);
                let v = [
                    dx * 0.1,
                    dy * 0.1 + (dx * dx + dy * dy + dz * dz).sqrt().sqrt() * 0.08,
                    dz * 0.1,
                ];
                self.spawn_item(lp, item, [pos.x, pos.y, pos.z], v, 0);
                let xp = hook_random(lp, key).next_int_bound(6).unwrap_or(0) as u32 + 1;
                // Vanilla constructs a single orb directly; ExperienceOrb.award would split it and draw a merge id.
                self.add_orb(lp, [owner.x, owner.y + 0.5, owner.z + 0.5], xp);
                if fish {
                    self.award_custom_stat(lp, "fish_caught", 1);
                }
            }
            return rod_damage.max(0) as u32;
        }
        if hook.ground.on_ground {
            damage = 2;
        }
        damage
    }
    /// getOpenWaterTypeForBlock: 0 above water, 1 inside water, 2 invalid.
    pub fn open_water_type(&self, lp: &ServerTurn, x: i32, y: i32, z: i32) -> u8 {
        let state = lp.common.lv.world.block(x, y, z);
        let f = self.common.res.facts().get(state);
        // `!state.isAir()`: cave_air and void_air are air too.
        if self.common.res.facts().is_air(state) || &*f.name == "minecraft:lily_pad" {
            return 0;
        }
        if f.fluid == Fluid::Water
            && f.fluid_level == 8
            && !f.fluid_falling
            && !f.full_collision
            && !f.legacy_solid
        {
            1
        } else {
            2
        }
    }
    /// calculateOpenWater over the 5x4x5 area around the hook.
    pub fn calculate_open_water(&self, lp: &ServerTurn, b: [i32; 3]) -> bool {
        let mut previous = 2u8;
        for dy in -1..=2 {
            let mut layer = None;
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let t = self.open_water_type(lp, b[0] + dx, b[1] + dy, b[2] + dz);
                    layer = Some(match layer {
                        None => t,
                        Some(l) if l == t => l,
                        Some(_) => 2,
                    });
                }
            }
            let layer = layer.unwrap_or(2);
            match layer {
                0 if previous == 2 => return false,
                1 if previous == 0 => return false,
                2 => return false,
                _ => {}
            }
            previous = layer;
        }
        true
    }
    /// `FishingHook.catchingFish`, drawing from the hook's own random in the store.
    pub(in crate::game::server_side) fn catching_fish(
        &mut self,
        lp: &mut ServerTurn,
        h: &mut Hook,
        key: EntityKey,
        (pos, vel): (Vec3, &mut Vec3),
        b: [i32; 3],
    ) {
        let mut speed = 1;
        let above = [b[0], b[1] + 1, b[2]];
        let sky = lp.common.lv.world.light(above[0], above[1], above[2]) >> 4 == 15;
        // Level.isRainingAt: rain (not snow) reaches the position.
        if hook_random(lp, key).next_float() < 0.25
            && self.with_level(lp, |b, level, _| {
                b.is_raining_at(level, BlockPos::new(above[0], above[1], above[2]))
            })
        {
            speed += 1;
        }
        if hook_random(lp, key).next_float() < 0.5 && !sky {
            speed -= 1;
        }
        let at = [pos.x, pos.y, pos.z];
        if h.nibble > 0 {
            h.nibble -= 1;
            if h.nibble <= 0 {
                h.time_until_lured = 0;
                h.time_until_hooked = 0;
                self.write_hook_data(lp, key, (&mut *h, &mut *vel), HookData::Biting(false));
            }
        } else if h.time_until_hooked > 0 {
            h.time_until_hooked -= speed;
            if h.time_until_hooked > 0 {
                // The fish swimming up: a bubble now and then, and a fishing particle to each side of its path.
                h.fish_angle += hook_random(lp, key).triangle(0.0, 9.188) as f32;
                let angle = h.fish_angle * (std::f64::consts::PI / 180.0) as f32;
                let (sin, cos) = (trig::sin(f64::from(angle)), trig::cos(f64::from(angle)));
                let distance = h.time_until_hooked as f32 * 0.1;
                let fish = [
                    pos.x + f64::from(sin * distance),
                    f64::from(pos.y.floor() as f32 + 1.0),
                    pos.z + f64::from(cos * distance),
                ];
                if self.water_block(lp, fish) {
                    if hook_random(lp, key).next_float() < 0.15 {
                        let spread = [f64::from(sin), 0.1, f64::from(cos)];
                        let at = [fish[0], fish[1] - f64::from(0.1f32), fish[2]];
                        self.send_particles(lp, ParticleType::Bubble, at, spread, 0.0, 1);
                    }
                    let (x, z) = (sin * 0.04, cos * 0.04);
                    for side in [1.0f32, -1.0] {
                        let spread = [f64::from(z * side), 0.01, f64::from(-x * side)];
                        self.send_particles(lp, ParticleType::Fishing, fish, spread, 1.0, 0);
                    }
                }
            } else {
                // The mods hear a server player's fish bite, and may call it off: the wait starts over.
                if let (Some(uuid), Some(name)) = (
                    self.server.players.actor_uuid(),
                    self.server.players.actor_name().map(str::to_owned),
                ) {
                    let mut cancel = false;
                    self.native_player_fish(lp, uuid, &name, 1, &mut cancel);
                    if cancel {
                        h.time_until_lured = 0;
                        h.time_until_hooked = 0;
                        return;
                    }
                }
                let random = hook_random(lp, key);
                let pitch = 1.0 + (random.next_float() - random.next_float()) * 0.4;
                self.server_play_sound("minecraft:entity.fishing_bobber.splash", at, 0.25, pitch);
                // The bite: bubbles and fishing particles around the bobber.
                let at = [pos.x, pos.y + 0.5, pos.z];
                let count = (1.0 + SIZE as f32 * 20.0) as u32;
                let spread = [SIZE, 0.0, SIZE];
                for kind in [ParticleType::Bubble, ParticleType::Fishing] {
                    self.send_particles(lp, kind, at, spread, f64::from(0.2f32), count);
                }
                h.nibble = bite_nibble(hook_random(lp, key));
                self.write_hook_data(lp, key, (&mut *h, &mut *vel), HookData::Biting(true));
            }
        } else if h.time_until_lured > 0 {
            h.time_until_lured -= speed;
            let mut tease = 0.15f32;
            if h.time_until_lured < 20 {
                tease += (20 - h.time_until_lured) as f32 * 0.05;
            } else if h.time_until_lured < 40 {
                tease += (40 - h.time_until_lured) as f32 * 0.02;
            } else if h.time_until_lured < 60 {
                tease += (60 - h.time_until_lured) as f32 * 0.01;
            }
            if hook_random(lp, key).next_float() < tease {
                // A splash where a fish is teasing the bait.
                let angle = (hook_random(lp, key).next_float() * 360.0)
                    * (std::f64::consts::PI / 180.0) as f32;
                let distance = hook_random(lp, key).next_float() * 35.0 + 25.0;
                let fish = [
                    pos.x + f64::from(trig::sin(f64::from(angle)) * distance) * 0.1,
                    f64::from(pos.y.floor() as f32 + 1.0),
                    pos.z + f64::from(trig::cos(f64::from(angle)) * distance) * 0.1,
                ];
                if self.water_block(lp, fish) {
                    let count = 2 + hook_random(lp, key).next_int_bound(2).unwrap_or(0) as u32;
                    let spread = [f64::from(0.1f32), 0.0, f64::from(0.1f32)];
                    self.send_particles(lp, ParticleType::Splash, fish, spread, 0.0, count);
                }
            }
            if h.time_until_lured <= 0 {
                h.fish_angle = hook_random(lp, key).next_float() * 360.0;
                h.time_until_hooked = 20 + hook_random(lp, key).next_int_bound(61).unwrap_or(0);
            }
        } else {
            let range = h.medium.as_ref().and_then(|m| m.lure_ticks);
            h.time_until_lured = lure_wait(hook_random(lp, key), range, h.lure);
        }
    }
    /// `catchingFish`'s check below a fish: the block under it is water.
    pub(in crate::game::server_side) fn water_block(
        &self,
        lp: &ServerTurn,
        fish: [f64; 3],
    ) -> bool {
        let state = lp.common.lv.world.block(
            fish[0].floor() as i32,
            (fish[1] - 1.0).floor() as i32,
            fish[2].floor() as i32,
        );
        &*self.common.res.facts().get(state).name == "minecraft:water"
    }
    /// Sets one of the hook's synced data and runs the `onSyncedDataUpdated` it latches on `h`, which the tick holds out of the bodies.
    fn write_hook_data(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        (h, vel): (&mut Hook, &mut Vec3),
        data: HookData,
    ) {
        let at = ServerOccupant::Entity(key);
        let mut edit = self.edit_server(lp);
        if let Some(mut synced) = edit.synced(at)
            && let Some(mut view) = synced.view::<FishingHookC>()
        {
            let _ = match data {
                HookData::Biting(on) => view.set(FishingHookC::DATA_BITING, on),
                HookData::HookedEntity(id) => view.set(
                    FishingHookC::DATA_HOOKED_ENTITY,
                    id.map_or(0, |id| id as i32 + 1),
                ),
            };
        }
        let latches = edit.take_effect_latches(at);
        if latches & EFFECT_LATCH_HOOK_ENTITY != 0 {
            h.hooked_in = hooked_in_from_slot(edit.store(), at);
        }
        if latches & EFFECT_LATCH_HOOK_BITING != 0 {
            apply_biting(h, biting_from_slot(edit.store(), at), vel);
        }
    }
    /// `FishingHook.tick` for the hook `key`, run inside its turn after `baseTick`.
    pub fn tick_hook_body(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp.common.lv.store.base(key) else {
            return Ok(());
        };
        let _id = base.id.wire() as u32;
        let (mut pos, mut vel) = (base.position(), base.velocity);
        let Some(hook) = lp.common.lv.bodies.hooks.remove(key) else {
            return Ok(());
        };
        crate::game::record_turn!(lp.common.lv.dim(), _id, "minecraft:fishing_bobber", None);
        let owner = hook.owner_ref.and_then(|owner| self.hook_owner(lp, &owner));
        let kept = match owner {
            Some(Target::Guest(conn)) if Some(conn) != self.server.players.actor_conn() => {
                let mut slot = Some(hook);
                let ran = self.as_player(lp, conn, |game, lp| {
                    game.tick_hook(lp, key, slot.take()?, (&mut pos, &mut vel))
                });
                match ran {
                    Some(kept) => kept,
                    None => slot,
                }
            }
            Some(_) => self.tick_hook(lp, key, hook, (&mut pos, &mut vel)),
            None => None,
        };
        match kept {
            Some(mut hook) => {
                let (yaw, pitch, on_ground, fall_distance) = (
                    hook.yaw,
                    hook.pitch,
                    hook.ground.on_ground,
                    hook.fall_distance,
                );
                let sync_delta = hook.take_sync_delta();
                self.sync_hook_pose(lp, key, pos, vel, (yaw, pitch), on_ground, fall_distance);
                if !sync_delta.is_empty() {
                    self.edit_server(lp).request_sync(key, sync_delta);
                }
                lp.common.lv.bodies.hooks.insert(key, hook);
            }
            None => self.discard_fishing_hook(lp, key),
        }
        Ok(())
    }
    /// The hook's tick as its owner's turn: its new state, or none when it is discarded.
    fn tick_hook(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        mut h: Hook,
        (pos, vel): (&mut Vec3, &mut Vec3),
    ) -> Option<Hook> {
        h.sync_delta = sunrise_sim::store::entity_store::SyncBits::EMPTY;
        let base = lp.common.lv.store.base(key)?;
        let (id, uuid, tick_count) = (base.id.get(), base.uuid, base.tick_count);
        h.sync_random
            .set_seed(synchronized_seed(uuid, self.level_data.game_time));
        let owner_feet = lp.common.pl.player.as_ref().map(|p| p.position)?;
        // shouldStopFishing: a rod in either hand, within 32 blocks.
        let d2 = (pos.x - owner_feet.x).powi(2)
            + (pos.y - owner_feet.y).powi(2)
            + (pos.z - owner_feet.z).powi(2);
        if !self.holds_rod(lp) || d2 > 1024.0 {
            return None;
        }
        let advanced = tick_count.wrapping_add(1);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            *actor.tick_count_mut() = advanced;
        }
        let ticks = advanced as i32;
        h.tick_count = ticks;
        h.previous_yaw = h.yaw;
        h.previous_pitch = h.pitch;
        // Projectile.tick: update leftOwner using the caster's full root-vehicle tree.
        if !h.left_owner {
            let swept = bounds(*pos)
                .expand_towards(*vel)
                .inflate(Vec3::new(1.0, 1.0, 1.0));
            h.left_owner = self.outside_owner_collision_range(lp, Who::Player, swept);
        }
        h.previous = *pos;
        if h.ground.on_ground {
            h.life += 1;
            if h.life >= 1200 {
                return None;
            }
        } else {
            h.life = 0;
        }
        let b = [
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        ];
        let liquid = self
            .common
            .water_height(&lp.common, b[0], b[1], b[2])
            .map_or(0.0, |w| w.0);
        // Out of water, a mod may say the bobber floats here all the same.
        let hooked = matches!(h.state, State::Hooked(_));
        let medium = if liquid > 0.0 || hooked {
            None
        } else {
            self.hook_medium(lp, id, *pos, Some(owner_feet), true)
        };
        let surface = medium.as_ref().map(|m| m.answer.surface);
        match medium {
            Some(m) => {
                h.medium = Some(HookMedium {
                    mod_id: m.mod_id,
                    loot_table: m.answer.loot_table,
                    lure_ticks: m.answer.lure_ticks,
                });
            }
            // Out of the medium (in water, or answered None) it rolls vanilla's table again.
            None if !hooked => h.medium = None,
            None => {}
        }
        let in_water = liquid > 0.0 || surface.is_some();
        match h.state {
            State::Flying => {
                // FishingHook.tick: if hookedIn was set on a prior tick, freeze and transition.
                if let Some(hooked_id) = h.hooked_in {
                    *vel = Vec3::ZERO;
                    h.state = State::Hooked(hooked_id);
                    return Some(h);
                }
                if in_water {
                    *vel = Vec3::new(vel.x * 0.3, vel.y * 0.2, vel.z * 0.3);
                    h.state = State::Bobbing;
                    return Some(h);
                }
                // checkCollision: find the first block and entity on the movement segment.
                let to = pos.add_vector(*vel);
                let block_hit = self.common.hook_block_hit(&lp.common, *pos, to);
                let entity_end = block_hit.map_or(to, |hit| hit.location);
                let margin = sunrise_sim::projectiles::compute_margin(ticks);
                let search_area = bounds(*pos)
                    .expand_towards(*vel)
                    .inflate(Vec3::new(1.0, 1.0, 1.0));
                let mut best = sunrise_sim::projectiles::NearestHit::new();
                let query = sunrise_gameplay_common::game::creatures::TargetQuery {
                    include_guests: true,
                    include_items: true,
                    ..Default::default()
                };
                self.visit_projectile_targets(lp, query, &[], |c| {
                    if !h.left_owner && self.in_same_vehicle_tree(lp, Who::Player, c.who) {
                        return;
                    }
                    best.consider(c, search_area, *pos, entity_end, margin);
                });
                let hit = best.finish().map(|(who, at)| {
                    let hit_id = match who {
                        Who::Player => self.own_entity_id(lp) as u32,
                        Who::Mob(hit_id) => hit_id,
                    };
                    (hit_id, at)
                });
                let impact = match (hit, block_hit) {
                    (Some((hit_id, at)), _) => sunrise_sim::projectiles::Hit::Entity {
                        who: Who::Mob(hit_id),
                        at,
                    },
                    (None, Some(hit)) => sunrise_sim::projectiles::Hit::Block {
                        pos: [hit.block.x, hit.block.y, hit.block.z],
                        face: hit.direction.normal(),
                        at: hit.location,
                    },
                    (None, None) => sunrise_sim::projectiles::Hit::None,
                };
                let (hook, canceled) =
                    self.fishing_impact(lp, key, id, h, (&mut *pos, &mut *vel), impact)?;
                h = hook;
                // A veto skips only hit handling; Entity.move below still stops a flying bobber against solid shapes.
                if let Some((hit_id, at)) = hit.filter(|_| !canceled) {
                    if hit_id >= sunrise_gameplay_common::game::dragon_common::SPECIAL {
                        // Vanilla onSyncedDataUpdated resolves level.getEntity(part.id) == null, clearing hookedIn.
                        self.projectile_landed_event(lp, id, Some(Who::Player), [at.x, at.y, at.z]);
                    } else if hit_id != 0 {
                        let breeze = Self::live_key(lp, hit_id)
                            .filter(|live| {
                                crate::game::server_side::creatures_server::borrowed_tick::mob_read(
                                    &lp.common.lv.bodies.mobs,
                                    &lp.common.lv.store,
                                    *live,
                                )
                                .is_some_and(|m| {
                                    m.synced.alive()
                                        && m.mob.species() == sunrise_sim::mobs::Species::Breeze
                                })
                            })
                            .and_then(|live| lp.common.lv.store.base(live))
                            .map(|base| {
                                let at = base.position();
                                [at.x, at.y, at.z]
                            });
                        if breeze.is_none() {
                            self.redirect_projectile(
                                lp,
                                hit_id,
                                Some(Who::Player),
                                self.common.level.player_uuid,
                                self.server.players.actor_conn(),
                                None,
                            );
                        }
                        let collision =
                            hit_entity(&mut h, vel, hook_random(lp, key), hit_id, breeze.is_some());
                        match collision {
                            EntityCollision::Deflected { first, rot } => {
                                if first {
                                    h.previous_yaw += rot;
                                    if let Some(at) = breeze {
                                        self.server_play_sound(
                                            "minecraft:entity.breeze.deflect",
                                            at,
                                            1.0,
                                            1.0,
                                        );
                                    }
                                }
                            }
                            EntityCollision::Hooked => {
                                self.write_hook_data(
                                    lp,
                                    key,
                                    (&mut h, &mut *vel),
                                    HookData::HookedEntity(Some(hit_id)),
                                );
                                self.projectile_landed_event(
                                    lp,
                                    id,
                                    Some(Who::Player),
                                    [at.x, at.y, at.z],
                                );
                            }
                        }
                    }
                } else if let Some(hit) = block_hit.filter(|_| !canceled && hit.is_none()) {
                    let projectile = ProjectileHitter {
                        owner: Some(Who::Player),
                        guest: self.server.players.actor_conn(),
                        arrow: false,
                        kind: "minecraft:fishing_bobber",
                        position: *pos,
                    };
                    let block = [hit.block.x, hit.block.y, hit.block.z];
                    let face = hit.direction.normal();
                    if let Err(error) =
                        self.projectile_block_impact(lp, &projectile, block, hit.location, face)
                    {
                        log::error!("fishing block impact: {error}");
                    }
                    self.target_block_hit(lp, &projectile, block, hit.location, face);
                    // Projectile.onHit on a block: PROJECTILE_LAND at block center with post-callback state.
                    self.projectile_block_landed_event(lp, id, Some(Who::Player), block);
                    *vel = rebound(*vel, hit.location, *pos);
                }
            }
            State::Hooked(hooked_id) => {
                // updateHookedEntity: ride the hooked mob, player or item at 0.8 of its height.
                let hooked = self.hooked_anchor(lp, hooked_id);
                match hooked {
                    Some((at, height)) => *pos = Vec3::new(at.x, at.y + height * 0.8, at.z),
                    None => {
                        self.write_hook_data(
                            lp,
                            key,
                            (&mut h, &mut *vel),
                            HookData::HookedEntity(None),
                        );
                        h.state = State::Flying;
                    }
                }
                return Some(h);
            }
            State::Bobbing => {
                let v = *vel;
                let mut force = match surface {
                    Some(surface) => pos.y + v.y - surface,
                    None => pos.y + v.y - f64::from(b[1]) - f64::from(liquid),
                };
                if force.abs() < 0.01 {
                    force += force.signum() * 0.1;
                }
                let r = f64::from(hook_random(lp, key).next_float());
                *vel = Vec3::new(v.x * 0.9, v.y - force * r * 0.2, v.z * 0.9);
                if h.nibble <= 0 && h.time_until_hooked <= 0 {
                    h.open_water = true;
                } else {
                    // A medium has no water around it to be open: it counts as open.
                    h.open_water = h.open_water
                        && h.out_of_water < 10
                        && (surface.is_some() || self.calculate_open_water(lp, b));
                }
                if in_water {
                    h.out_of_water = (h.out_of_water - 1).max(0);
                    if h.nibble > 0 {
                        let dip = -0.1
                            * f64::from(h.sync_random.next_float())
                            * f64::from(h.sync_random.next_float());
                        vel.y += dip;
                    }
                    self.catching_fish(lp, &mut h, key, (*pos, &mut *vel), b);
                } else {
                    h.out_of_water = (h.out_of_water + 1).min(10);
                }
            }
        }
        if !in_water && !h.ground.on_ground && h.hooked_in.is_none() {
            // FishingHook.tick adds all three components, including the horizontal zeroes.
            *vel = vel.add_vector(Vec3::new(0.0, -f64::from(0.03_f32), 0.0));
        }
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        // Entity.move scales the move by a cobweb's or powder snow's multiplier once, then zeroes the motion.
        let mut movement = *vel;
        if h.stuck.length_squared() > 1.0e-7 {
            movement = Vec3::new(
                movement.x * h.stuck.x,
                movement.y * h.stuck.y,
                movement.z * h.stuck.z,
            );
            h.stuck = Vec3::ZERO;
            *vel = Vec3::ZERO;
        }
        let from = *pos;
        // The bobber's Entity.move goes through the move gate (#2414); PR 1a records the movement unchanged.
        let mut gate = sunrise_sim::move_gate::armed(
            &self.common.loop_context,
            id,
            "minecraft:fishing_bobber",
            sunrise_world::entity_move::MoverType::SelfMovement,
            movement,
        );
        let wanted = gate.delta();
        if let Ok(moved) = sunrise_sim::move_gate::scene_resolve(
            &mut gate,
            &mut scene,
            bounds(*pos),
            wanted,
            0.0,
            h.ground.on_ground,
        ) {
            if sunrise_sim::entities::move_applies(wanted, moved) {
                *pos = Vec3::new(pos.x + moved.x, pos.y + moved.y, pos.z + moved.z);
            }
            self.server_move_bobber_response(lp, id, *pos, &mut h.ground, wanted, moved, &mut *vel);
            h.fall_distance =
                self.common
                    .vehicle_fall_reset(&lp.common, h.fall_distance, from, moved);
            if !in_water && moved.y < 0.0 {
                h.fall_distance -= f64::from(moved.y as f32);
            }
            if in_water || h.ground.on_ground {
                h.fall_distance = 0.0;
            }
            // Entity.move ends with applyEffectsFromBlocks, before the bobber turns.
            let tops = {
                let side = game_side!(lp; self);
                let motion = self.common.body_motion(&lp.common, &side);
                h.apply_block_effects(motion, (from, *pos), (wanted, moved), &mut *vel)
            };
            for top in tops {
                self.bubble_column_particles(lp, top);
            }
            // FishingHook.tick turns before grounding or drag zeros/scales motion.
            let [yaw, pitch] = hook_rotation(*vel);
            let lerp = sunrise_sim::entities::arrows::lerp_rotation;
            h.yaw = lerp(h.previous_yaw, yaw);
            h.pitch = lerp(h.previous_pitch, pitch);
            if h.state == State::Flying && (h.ground.on_ground || h.ground.horizontal_collision) {
                *vel = Vec3::ZERO;
            }
        }
        self.entity_powder_snow_particles(lp, h.previous, *pos, bounds(*pos), *vel, false);
        *vel = Vec3::new(vel.x * 0.92, vel.y * 0.92, vel.z * 0.92);
        Some(h)
    }
    /// Where the entity `id` a hook holds stands and how tall it is; none once it is gone or dead.
    fn hooked_anchor(&self, lp: &ServerTurn, id: u32) -> Option<(Vec3, f64)> {
        let store = &lp.common.lv.store;
        match EntityId::new(id).and_then(|entity| store.by_id(entity))? {
            ServerOccupant::Entity(live) => {
                let base = store.base(live).filter(|b| !b.is_removed())?;
                if crate::game::server_side::creatures_server::borrowed_tick::mob_read(
                    &lp.common.lv.bodies.mobs,
                    &lp.common.lv.store,
                    live,
                )
                .is_some_and(|m| !m.synced.alive())
                {
                    return None;
                }
                let bodies = &lp.common.lv.bodies;
                if bodies.item_frames.contains(live) || bodies.paintings.contains(live) {
                    let b = store.bounds(live)?;
                    let (lo, hi) = (b.min_position(), b.max_position());
                    return Some((
                        Vec3::new(
                            (lo.x + hi.x) * 0.5,
                            (lo.y + hi.y) * 0.5,
                            (lo.z + hi.z) * 0.5,
                        ),
                        f64::from(0.5_f32),
                    ));
                }
                if base.kind == mod_api::__private::entity_types::LEASH_KNOT {
                    return Some((base.position(), f64::from(0.5_f32)));
                }
                let height = store
                    .bounds(live)
                    .map_or(0.0, |b| b.max_position().y - b.min_position().y);
                Some((base.position(), height))
            }
            ServerOccupant::Player(_) => {
                let who = if lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|pl| pl.entity_id as u32 == id)
                {
                    Who::Player
                } else {
                    Who::Mob(id)
                };
                let target = self.live_target_bounds(lp, who)?;
                let (lo, hi) = (target.min_position(), target.max_position());
                Some((
                    Vec3::new((lo.x + hi.x) / 2.0, lo.y, (lo.z + hi.z) / 2.0),
                    hi.y - lo.y,
                ))
            }
        }
    }
    pub(in crate::game) fn server_move_bobber_response(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        position: Vec3,
        ground: &mut sunrise_world::ground_support::GroundState,
        wanted: Vec3,
        moved: Vec3,
        velocity: &mut Vec3,
    ) {
        let side = game_side!(lp; self);
        let motion = self.common.body_motion(&lp.common, &side);
        let authoritative =
            motion.context.side() == sunrise_world::native_load_context::LoopSide::Server;
        motion.record_move(
            sunrise_sim::motion::BodyCollision {
                footprint: (position, bounds(position)),
                movement: (wanted, moved),
                authoritative,
                context: sunrise_sim::motion::BodyMotion::entity_context(id, position),
                subject: None,
            },
            ground,
        );
        let effect = motion.legacy_contact(position, ground);
        let entity = (id, "minecraft:fishing_bobber");
        let response = motion.restitute(
            entity,
            sunrise_sim::motion::BodyMove {
                wanted,
                moved,
                effect,
            },
            f64::from(0.03_f32),
            0.98_f32,
            *velocity,
            0.0,
        );
        *velocity = self.finish_body_restitution(lp, entity, position, response);
        let side = game_side!(lp; self);
        let motion = self.common.body_motion(&lp.common, &side);
        motion.apply_block_speed(position, velocity);
        let writes = self.body_step_on(lp, entity, (position, bounds(position)), ground, velocity);
        super::entity::apply_contact_writes(writes, velocity, None, None, None);
    }
    /// `FishingHook.pullEntity` on the guests the hooks reeled in this tick pulled: the server's copy of their velocity moves and no motion is sent, their client pulls itself on event 31.
    pub(in crate::game::server_side) fn flush_hook_pulls(&mut self, lp: &mut ServerTurn) {
        let level = lp.lv.hub_level();
        let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.server.hook_pulls)
            .into_iter()
            .partition(|(origin, ..)| *origin == level);
        self.server.hook_pulls = kept;
        for (_, id, delta) in due {
            let push = |_g: &mut Self, lp: &mut ServerTurn| {
                if let Some(p) = lp.common.pl.player.as_mut() {
                    p.velocity = p.velocity.add_vector(delta);
                }
            };
            let conn = self.server.lan.as_ref().and_then(|host| {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.entity_id as u32 == id)
                    .map(|g| g.conn)
            });
            if let Some(conn) = conn {
                let _ = self.as_player(lp, conn, push);
            }
        }
    }
}
impl crate::game::ServerGame<'_> {
    /// Update a cast bobber's support in the level that owns the hook.
    pub(in crate::game::server_side) fn set_fishing_hook_ground(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        on_ground: bool,
    ) -> Result<(), mod_api::MoveWriteError> {
        let Some((key, hook, _)) = self.fishing_hook_by_id(lp, id) else {
            return Err(mod_api::MoveWriteError::Stale);
        };
        let mut ground = hook.ground;
        let Some(at) = lp.common.lv.store.base(key).map(|b| b.position()) else {
            return Err(mod_api::MoveWriteError::Stale);
        };
        ground.on_ground = on_ground;
        let mut scene = sunrise_level::collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        let scan = scene.update_ground_support(
            &mut ground,
            at,
            bounds(at),
            None,
            sunrise_sim::motion::BodyMotion::entity_context(id, at),
        );
        let Some(hook) = lp.common.lv.bodies.hooks.get_mut(key) else {
            return Err(mod_api::MoveWriteError::Stale);
        };
        hook.ground = ground;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_on_ground(ground.on_ground);
        }
        scan.map_err(|_| mod_api::MoveWriteError::Unavailable)
    }

    /// Takes a cast hook out of the level (`Entity.discard`).
    pub fn remove_fishing_hook(&mut self, lp: &mut ServerTurn, id: u32) {
        let Some(key) =
            Self::live_key(lp, id).filter(|key| lp.common.lv.bodies.hooks.contains(*key))
        else {
            return;
        };
        self.discard_fishing_hook(lp, key);
    }

    /// The cast hook with an entity id, its key and the UUID of the player who cast it.
    pub fn fishing_hook_by_id<'a>(
        &'a self,
        lp: &'a ServerTurn,
        id: u32,
    ) -> Option<(EntityKey, &'a Hook, u128)> {
        let key = Self::live_key(lp, id)?;
        let hook = lp.common.lv.bodies.hooks.get(key)?;
        Some((key, hook, hook.owner_ref?.uuid()))
    }

    /// The table `id` a mod's medium names, as a catch rolls it: None, so vanilla's table rolls, for an id that is not an identifier or names no table, with one warning.
    pub(in crate::game::server_side) fn medium_table(
        &self,
        mod_id: &'static str,
        id: &str,
    ) -> Option<String> {
        let table = sunrise_core::identifier::Identifier::parse(id)
            .ok()
            .map(|table| table.to_string());
        let Some(loot) = self.server.server_loot.0.get() else {
            // No tables loaded: nothing rolls, so there is nothing to check against.
            return table;
        };
        let malformed = table.is_none();
        if let Some(table) = table.filter(|table| loot.has_table(table)) {
            return Some(table);
        }
        let mut warned = WARNED_TABLES.lock().unwrap_or_else(|e| e.into_inner());
        if !warned.iter().any(|(m, t)| *m == mod_id && t == id) {
            let why = if malformed {
                "not an identifier"
            } else {
                "not loaded"
            };
            log::warn!(
                "mod {mod_id}: fishing_medium names the loot table {id:?}, which is {why}; \
                 the catch rolls {FISHING_TABLE}"
            );
            warned.push((mod_id, id.to_owned()));
        }
        None
    }
}

/// `FishingHook.onSyncedDataUpdated` on DATA_HOOKED_ENTITY: `hookedIn = level.getEntity(raw - 1)`.
fn hooked_in_from_slot(store: &EntityStore<ServerOccupant>, at: ServerOccupant) -> Option<u32> {
    let raw =
        slot_value::<ServerOccupant, i32>(store, at, FishingHookC::DATA_HOOKED_ENTITY.index());
    u32::try_from(raw.saturating_sub(1)).ok().filter(|id| {
        EntityId::new(*id)
            .and_then(|entity| store.by_id(entity))
            .is_some()
    })
}

fn biting_from_slot(store: &EntityStore<ServerOccupant>, at: ServerOccupant) -> bool {
    slot_value::<ServerOccupant, bool>(store, at, FishingHookC::DATA_BITING.index())
}

/// `FishingHook.onSyncedDataUpdated` on DATA_BITING: `biting` follows the flag, and a set flag plunges the hook by `syncronizedRandom`.
fn apply_biting(hook: &mut Hook, biting: bool, velocity: &mut Vec3) {
    hook.nibble = if biting { hook.nibble.max(1) } else { 0 };
    if biting {
        velocity.y = bite_impulse(&mut hook.sync_random);
    }
}

/// The consumer of `EFFECT_LATCH_HOOK_ENTITY` for a hook that stays in its bodies.
pub(crate) fn fishing_hook_sync_hooked_entity(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(key) = at.entity_key() else {
        return;
    };
    let hooked = hooked_in_from_slot(edit.store(), at);
    if let Some(hook) = bodies.hooks.get_mut(key) {
        hook.hooked_in = hooked;
    }
}

/// The consumer of `EFFECT_LATCH_HOOK_BITING` for a hook that stays in its bodies.
pub(crate) fn fishing_hook_sync_biting(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(key) = at.entity_key() else {
        return;
    };
    let biting = biting_from_slot(edit.store(), at);
    let Some(hook) = bodies.hooks.get_mut(key) else {
        return;
    };
    let Some(mut velocity) = edit.base(key).map(|base| base.velocity) else {
        return;
    };
    apply_biting(hook, biting, &mut velocity);
    if biting && let Some((mut actor, _)) = edit.turn_view(key) {
        actor.set_velocity(velocity);
    }
}

/// `FishingHook(Player, Level, int, int)`: `(ySin, yCos, y)` of the cast direction, using `Mth.sin`/`Mth.cos`, so straight down gives `xCos == -0.0`, y `-5`.
pub(in crate::game::server_side) fn cast_direction(yaw: f32, pitch: f32) -> (f32, f32, f32) {
    let ya = f64::from(-yaw * trig::DEG_TO_RAD - std::f32::consts::PI);
    let pa = f64::from(-pitch * trig::DEG_TO_RAD);
    let (y_sin, y_cos) = (trig::sin(ya), trig::cos(ya));
    let (x_cos, x_sin) = (-trig::cos(pa), trig::sin(pa));
    (y_sin, y_cos, (-(x_sin / x_cos)).clamp(-5.0, 5.0))
}

/// `FishingHook.onHitEntity`: a breeze deflects it; any other target is hooked through DATA_HOOKED_ENTITY by the caller.
fn hit_entity(
    hook: &mut Hook,
    vel: &mut Vec3,
    random: &mut impl RandomSource,
    id: u32,
    deflects: bool,
) -> EntityCollision {
    if deflects {
        let first = hook.last_deflected_by != Some(id);
        let mut rot = 0.0;
        if first {
            rot = 170.0 + random.next_float() * 20.0;
            hook.yaw += rot;
            *vel = vel.scale(-0.5);
            hook.last_deflected_by = Some(id);
            hook.sync_delta
                .insert(sunrise_sim::store::entity_store::SyncBits::NEEDS);
        }
        return EntityCollision::Deflected { first, rot };
    }
    EntityCollision::Hooked
}

/// `FishingHook.catchingFish`'s bite: `Mth.nextInt(random, 20, 40)` ticks of nibble.
fn bite_nibble(random: &mut impl RandomSource) -> i32 {
    20 + random.next_int_bound(21).unwrap_or(0)
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "fishing/tests.rs"]
pub(in crate::game) mod tests;
