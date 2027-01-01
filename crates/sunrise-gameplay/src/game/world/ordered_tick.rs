//! The unified entity walk: `ServerLevel.tick`'s `entityTickList.forEach` over the level's `TickList`, with `baseTick` inside each turn.

use super::Result;
use super::actors::{ActorRef, Actors as _, Located};
use super::natural_spawning::NearestPlayers;
use mod_api::EntityTypeKey;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::commands_common::target_id;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::native_ticks::TickRound as HookRound;
use sunrise_sim::{
    store::{
        entity_store::RuntimeBits, family::Family, key::EntityKey, level_lifetime::LevelInstance,
        occupant::ServerOccupant,
    },
    tick_schedule::{Continuation, TickRound, TurnFrame},
};

/// The `MobWorld` fields that do not change during one entity walk, built once per walk.
pub(in crate::game) struct WalkMobWorldInputs {
    pub rain: f32,
    pub thunder: f32,
    pub raining: bool,
    pub thundering: bool,
    pub clocks: sunrise_world::clock_layout::ClockValues,
    pub monsters_burn: bool,
    pub bees_stay_in_hive: bool,
    pub sky_darken: i32,
    pub daylight: bool,
    pub game_time: i64,
    pub day_time: i64,
    pub level: sunrise_core::LevelKey,
    pub sea_level: i32,
    pub world_seed: i64,
    pub biome_zoom: sunrise_core::biome::BiomeZoom,
    pub mob_griefing: bool,
    pub universal_anger: bool,
    pub mob_drops: bool,
    pub pvp: bool,
    pub max_entity_cramming: i32,
    pub authoritative: bool,
    pub mob_hooks: bool,
    pub goal_host: bool,
    pub asks_animal_tame: bool,
    pub asks_living_destroy_block: bool,
    pub asks_baby_spawn: bool,
    pub host_player: Option<sunrise_sim::mobs::PlayerView>,
    pub host_identity: Option<([i32; 4], u32)>,
    pub default_difficulty: sunrise_sim::mobs::spawning::LocalDifficulty,
    pub dragon: Option<(u32, sunrise_sim::mobs::TargetInfo)>,
}

/// What a level's entity walk keeps between its turns: the heard hooks, the round and the walk's hoisted buffers and caches.
#[derive(Default)]
pub struct TickWalkState {
    /// Whether the entity tick hooks are heard in this walk.
    pub told: super::native_ticks::Told,
    /// The pass this walk stamps and whether the level runs normally.
    pub round: TickRound,
    /// Whether this walk has already lent the guest views to a mob turn.
    pub guest_views_lent: bool,
    pub(in crate::game) guests_dirty: bool,
    pub(in crate::game) world_inputs_dirty: bool,
    pub(in crate::game) leash_boats_dirty: bool,
    pub(in crate::game) guests: sunrise_gameplay_common::lan::mob_players::GuestViews,
    pub(in crate::game) grid: sunrise_gameplay::lan::player_grid::PlayerGrid,
    pub(in crate::game) guest_conns_scratch: Vec<(u32, u128, [f64; 3])>,
    pub(in crate::game) guest_ids: Vec<(u32, u32)>,
    // LOOKUP
    pub(in crate::game) guest_slots: sunrise_level::fast_hash::FxHashMap<u32, usize>,
    pub(in crate::game) spare: Option<sunrise_sim::mobs::PlayerView>,
    pub(in crate::game) world_inputs: Option<WalkMobWorldInputs>,
    pub(in crate::game) mob_keys_scratch: Vec<EntityKey>,
    pub(in crate::game) turn_guest_events: Vec<(u32, u32, sunrise_sim::mobs::MobEvent)>,
    pub(in crate::game) turn_moves: Vec<sunrise_sim::mobs::living::section_writes::PositionWrite>,
    pub(in crate::game) turn_restocks: Vec<sunrise_sim::mobs::villager_brain::RestockNotice>,
    pub(in crate::game) turn_pending_effects: Vec<sunrise_sim::mobs::MobEvent>,
    pub(in crate::game) turn_hit_sounds: Vec<sunrise_gameplay_common::game::creatures::NativeSound>,
}

impl TickWalkState {
    fn begin(&mut self, round: TickRound, told: super::native_ticks::Told) {
        self.round = round;
        self.told = told;
        self.begin_creature_pass();
    }

    /// Resets the guest and world caches for a creature pass, keeping every buffer's capacity.
    pub(in crate::game) fn begin_creature_pass(&mut self) {
        self.guest_views_lent = false;
        self.guests_dirty = true;
        self.world_inputs_dirty = true;
        self.leash_boats_dirty = true;
        self.world_inputs = None;
        self.spare = None;
        self.guests.clear();
        self.guest_conns_scratch.clear();
        self.guest_ids.clear();
        self.guest_slots.clear();
    }

    /// Drops the walk's world inputs so the clocks' shared totals are unshared before the next tick advances them.
    pub(in crate::game) fn end_walk(&mut self) {
        self.world_inputs = None;
    }

    pub(in crate::game) fn invalidate_guests(&mut self) {
        self.guests_dirty = true;
    }

    pub(in crate::game) fn invalidate_world(&mut self) {
        self.world_inputs_dirty = true;
        self.leash_boats_dirty = true;
    }

    pub(in crate::game) fn invalidate_all(&mut self) {
        self.guests_dirty = true;
        self.world_inputs_dirty = true;
        self.leash_boats_dirty = true;
    }

    /// Marks the caches a non-mob family's body can change; mobs invalidate at their own writes, and an item's update listeners hold a `ServerHost`.
    fn invalidate_after_body(&mut self, family: Family, item_update_heard: bool) {
        match family {
            Family::Item if item_update_heard => self.invalidate_all(),
            Family::Mob
            | Family::Item
            | Family::ArmorStand
            | Family::ItemFrame
            | Family::Painting
            | Family::Cushion
            | Family::Knot
            | Family::Other => {}
            Family::Boat => {
                self.leash_boats_dirty = true;
                self.guests_dirty = true;
            }
            Family::Orb
            | Family::Projectile
            | Family::Trident
            | Family::Rocket
            | Family::Tnt
            | Family::Falling
            | Family::Cart
            | Family::EyeOfEnder
            | Family::Hook
            | Family::Bolt
            | Family::Crystal
            | Family::Fangs
            | Family::OminousSpawner
            | Family::Cloud
            | Family::Dragon
            | Family::General => self.invalidate_all(),
        }
    }
}

/// A decision that crosses a hook fire, naming the level and exact actor it was made for.
#[allow(dead_code)]
pub(in crate::game) type TurnContinuation<T> = Continuation<LevelInstance, ActorRef, T>;

/// What must still be true of an actor when a decision made before a fire is applied after it.
#[allow(dead_code)]
pub(in crate::game) trait StillHolds {
    fn still_holds(
        &self,
        game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        at: &Located,
    ) -> bool;
}

type Lp<'a> = &'a mut crate::game::server_side::ServerTurn;

fn family_of(kind: EntityTypeKey) -> Family {
    // A mod kind that is no declared general type is only told its tick.
    store_family(kind).unwrap_or(Family::Other)
}

/// A body of the `ride` family set zeroes the fall distance it keeps itself when its entity mounts a vehicle.
trait ResetRideFall {
    fn reset_ride_fall(&mut self);
}

macro_rules! ride_fall_distance {
    ($($body:ty),+ $(,)?) => {$(
        impl ResetRideFall for $body {
            fn reset_ride_fall(&mut self) {
                self.fall_distance = 0.0;
            }
        }
    )+};
}

ride_fall_distance!(
    sunrise_sim::thrown_trident::ThrownTrident,
    sunrise_gameplay_common::game::minecarts::Minecart,
    sunrise_gameplay_common::game::boats_common::Boat,
    sunrise_gameplay_common::game::fireworks::Rocket,
    sunrise_gameplay_common::game::FallingBlock,
    sunrise_gameplay_common::game::tnt_common::PrimedTnt,
    sunrise_gameplay_common::game::general::GeneralRow,
    sunrise_gameplay_common::game::fishing_common::Hook,
    sunrise_gameplay_common::game::dragon_common::Breath,
);

impl ResetRideFall for sunrise_sim::projectiles::Projectile {
    fn reset_ride_fall(&mut self) {
        self.fall_distance = 0.0;
        if let Some(arrow) = self.arrow.as_deref_mut() {
            arrow.fall_distance = 0.0;
        }
    }
}

impl ResetRideFall for sunrise_gameplay_common::game::dragon_common::Crystal {
    fn reset_ride_fall(&mut self) {
        self.fall.1 = 0.0;
    }
}

/// Whether the entity is gone to simulation: removed, or discarded by a handle and waiting for the level's removal sweep.
pub(in crate::game) fn entity_removed(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> bool {
    let lv = &lp.common.lv;
    let Some(base) = lv.store.base(key) else {
        return true;
    };
    let id = base.id.get();
    base.is_removed()
        || lv.store.life(key).is_some_and(|bits| {
            bits & (RuntimeBits::REMOVAL_PENDING | RuntimeBits::DESTROYING) != 0
        })
        || (!lv.persist.destroying_vehicle_stack.is_empty()
            && lv
                .persist
                .destroying_vehicle_stack
                .iter()
                .any(|target| target_id(*target) == Some(id)))
}

fn occupant_removed(lp: &crate::game::server_side::ServerTurn, at: ServerOccupant) -> bool {
    match at {
        ServerOccupant::Entity(key) => entity_removed(lp, key),
        ServerOccupant::Player(body) => lp.common.lv.store.player_body(body).is_none(),
    }
}

impl crate::game::ServerGame<'_> {
    /// One level tick's walk over the tick list: each entity or player that was listed when it began and still is, in listing order, then the transfers its turns raised.
    pub fn tick_entities_walk(&mut self, lp: Lp<'_>, running: bool) -> Result<()> {
        let _span = sunrise_level::spans::guard("tick_entities_walk");
        if let Some(writes) = &mut lp.common.lv.world.path_writes {
            writes.clear();
        }
        let mut hooks = self.native_tick_round(lp);
        let ticking = self.entity_ticking_area(lp);
        let listed = self.entity_tick_listed_area(lp);
        if running {
            self.tick_lead_sweeps(lp);
        }
        let mut walk = lp.common.lv.store.begin_tick_walk();
        self.server
            .ordered
            .begin(TickRound::new(walk.pass(), running), hooks.told);
        let mut players = self.server.level_players_scratch.take();
        if running {
            self.fill_level_players(lp, &mut players);
        }
        let nearest = NearestPlayers::new(&players);
        let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut first_error = None;
            while let Some(at) = lp.common.lv.store.next_tick_occupant(&mut walk) {
                if let Err(e) = self.tick_walk_root(lp, at, &ticking, &listed, &mut hooks, &nearest)
                {
                    first_error.get_or_insert(e);
                }
            }
            first_error
        }));
        self.server.ordered.end_walk();
        drop(nearest);
        players.clear();
        self.server.level_players_scratch.set(players);
        lp.common.lv.store.end_tick_walk(walk);
        let first_error = match walked {
            Ok(first_error) => first_error,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        self.drain_transfers_at_level_tick(lp);
        self.drain_entity_inside(lp);
        first_error.map_or(Ok(()), Err)
    }

    fn tick_walk_root(
        &mut self,
        lp: Lp<'_>,
        at: ServerOccupant,
        ticking: &impl Fn(i32, i32) -> bool,
        listed: &impl Fn(i32, i32) -> bool,
        hooks: &mut HookRound,
        nearest: &NearestPlayers<'_>,
    ) -> Result<()> {
        let is_player = matches!(at, ServerOccupant::Player(_));
        if occupant_removed(lp, at) || (!self.server.ordered.round.running && !is_player) {
            return Ok(());
        }
        if let ServerOccupant::Entity(key) = at {
            let Some(base) = lp.common.lv.store.base(key) else {
                return Ok(());
            };
            if family_of(base.kind) == Family::Mob {
                self.mob_check_despawn_listed(lp, key, nearest, listed);
            }
            let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
                return Ok(());
            };
            let pos = base.position();
            if !ticking(pos.x.floor() as i32, pos.z.floor() as i32)
                || !self.entity_position_accessible(lp, [pos.x, pos.y, pos.z])
            {
                return Ok(());
            }
        }
        let seated = (lp.common.lv.store.riding().vehicle_of(at))
            .is_some_and(|vehicle| !occupant_removed(lp, vehicle));
        if seated {
            return Ok(());
        }
        let root = TurnFrame {
            occupant: at,
            parent: None,
            seats: (),
            continuation: (),
        };
        self.tick_turn(lp, &root, hooks)
    }

    /// One turn, then its passengers, as `ServerLevel.tickNonPassenger` and `tickPassenger` do.
    fn tick_turn(
        &mut self,
        lp: Lp<'_>,
        frame: &TurnFrame<()>,
        hooks: &mut HookRound,
    ) -> Result<()> {
        let turn = match frame.occupant {
            ServerOccupant::Entity(key) => self.tick_entity_turn(lp, frame, key, hooks),
            // A player's own tick runs in its guest turn; here it only takes `baseTick` and its seat.
            ServerOccupant::Player(_) => {
                self.server.ordered.invalidate_guests();
                self.turn_seam(lp, frame, |_, _| Ok(()))
            }
        };
        let passengers = self.tick_passengers(lp, frame, hooks);
        turn.and(passengers)
    }

    fn tick_entity_turn(
        &mut self,
        lp: Lp<'_>,
        frame: &TurnFrame<()>,
        key: EntityKey,
        hooks: &mut HookRound,
    ) -> Result<()> {
        let Some(base) = lp.common.lv.store.base(key) else {
            return Ok(());
        };
        let (id, kind) = (base.id.wire() as u32, base.kind);
        let family = family_of(kind);
        #[cfg(feature = "state-digest")]
        let recording = crate::game::state_transcript::is_recording();
        #[cfg(not(feature = "state-digest"))]
        let recording = false;
        let name = (hooks.told.listening() || recording)
            .then(|| mod_api::__private::entity_type_key_id(kind))
            .flatten();
        let name = name.as_deref().unwrap_or_default();
        crate::game::record_turn!(
            lp.common.lv.dim(),
            id,
            name,
            frame
                .parent
                .and_then(|parent| self.occupant_wire(lp, parent))
        );
        if hooks.told.pre {
            let proceeds = self.native_tick_pre_one(lp, hooks, id, name);
            self.server.ordered.invalidate_all();
            if !proceeds {
                return Ok(());
            }
        }
        if family == Family::Mob {
            self.sync_sleeping_mob(lp, key);
        }
        // ServerLevel.tickNonPassenger fires Post after any uncanceled Pre, even for an entity removed in its tick; one its Pre removed never ticks.
        let ticks =
            hooks.told.post && lp.common.lv.store.view().is_live(key) && !entity_removed(lp, key);
        let result = self.turn_seam(lp, frame, |game, lp| game.tick_entity_body(lp, key, family));
        if ticks {
            self.native_tick_post_one(lp, hooks, id, name);
            self.server.ordered.invalidate_all();
        }
        result
    }

    /// The single seam every turn runs through: `rideTick`'s reset for a passenger, `baseTick`, the family's tick, then the passenger's seat.
    fn turn_seam(
        &mut self,
        lp: Lp<'_>,
        frame: &TurnFrame<()>,
        body: impl FnOnce(&mut Self, Lp<'_>) -> Result<()>,
    ) -> Result<()> {
        let at = frame.occupant;
        if frame.parent.is_some() {
            self.ride_tick_enter(lp, at);
        }
        self.base_tick_occupant(lp, at);
        if occupant_removed(lp, at) {
            return Ok(());
        }
        let result = body(self, lp);
        if let Some(vehicle) = frame.parent
            && !occupant_removed(lp, at)
        {
            self.ride_tick_leave(lp, vehicle, at);
        }
        result
    }

    /// `rideTick`'s reset: a passenger starts its turn with no motion and no fall.
    fn ride_tick_enter(&mut self, lp: Lp<'_>, at: ServerOccupant) {
        let ServerOccupant::Entity(key) = at else {
            return;
        };
        let Some(family) = lp.common.lv.store.base(key).map(|b| family_of(b.kind)) else {
            return;
        };
        {
            let mut edit = self.edit_server(lp);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                actor.set_velocity(Vec3::ZERO);
                actor.set_fall_distance(0.0);
            }
        }
        let bodies = &mut lp.common.lv.bodies;
        sunrise_gameplay_common::level_body!(
            ride, get_mut, bodies, family, key,
            mob = none,
            e => e.reset_ride_fall()
        );
    }

    /// `rideTick`'s end: the vehicle positions the passenger it just ticked.
    fn ride_tick_leave(&mut self, lp: Lp<'_>, vehicle: ServerOccupant, at: ServerOccupant) {
        self.position_passenger(lp, vehicle, at);
    }

    /// `Entity.baseTick` for an entity and a player; the store detaches riders and each family's body runs the other parts.
    fn base_tick_occupant(&mut self, lp: Lp<'_>, at: ServerOccupant) {
        if occupant_removed(lp, at) {
            return;
        }
        self.base_boarding_cooldown(lp, at);
        if occupant_removed(lp, at) {
            return;
        }
        self.base_handle_portal(lp, at);
    }

    /// `if (boardingCooldown > 0) --boardingCooldown`, for a mob's own count.
    fn base_boarding_cooldown(&mut self, lp: Lp<'_>, at: ServerOccupant) {
        if let ServerOccupant::Entity(key) = at
            && let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key)
        {
            mob.extra.boarding_cooldown = (mob.extra.boarding_cooldown - 1).max(0);
        }
    }

    /// `ServerLevel.tickPassenger` for each rider that still rides this turn's vehicle and is listed or a player; a removed vehicle's riders tick at their own slots.
    fn tick_passengers(
        &mut self,
        lp: Lp<'_>,
        frame: &TurnFrame<()>,
        hooks: &mut HookRound,
    ) -> Result<()> {
        let vehicle = frame.occupant;
        let riders = lp.common.lv.store.riding().passengers_of(vehicle);
        if riders.is_empty() || occupant_removed(lp, vehicle) {
            return Ok(());
        }
        let riders = riders.to_vec();
        let mut first_error = None;
        for rider in riders {
            let store = &lp.common.lv.store;
            let listed =
                matches!(rider, ServerOccupant::Player(_)) || store.tick_list().contains(rider);
            if store.riding().vehicle_of(rider) != Some(vehicle)
                || occupant_removed(lp, rider)
                || !listed
            {
                continue;
            }
            let child = TurnFrame {
                occupant: rider,
                parent: Some(vehicle),
                seats: (),
                continuation: (),
            };
            if let Err(e) = self.tick_turn(lp, &child, hooks) {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Each of the 25 families' own tick, run inside a turn after `baseTick`.
    fn tick_entity_body(&mut self, lp: Lp<'_>, key: EntityKey, family: Family) -> Result<()> {
        let result = self.run_entity_body(lp, key, family);
        let item_update_heard = family == Family::Item
            && mod_api::__private::has_part_hook(mod_api::HookId::OnEntityItemUpdate);
        self.server
            .ordered
            .invalidate_after_body(family, item_update_heard);
        result
    }

    fn run_entity_body(&mut self, lp: Lp<'_>, key: EntityKey, family: Family) -> Result<()> {
        match family {
            Family::Mob => self.tick_mob_body(lp, key),
            Family::Item => Ok(self.tick_item_body(lp, key)?),
            Family::Orb => Ok(self.tick_orb_body(lp, key)?),
            Family::Projectile => self.tick_projectile_body(lp, key),
            Family::Trident => self.tick_trident_body(lp, key),
            Family::Rocket => self.tick_rocket_body(lp, key),
            Family::Tnt => self.tick_tnt_body(lp, key),
            Family::Falling => self.tick_falling_body(lp, key),
            Family::Boat => self.tick_boat_body(lp, key),
            Family::Cart => self.tick_cart_body(lp, key),
            Family::ArmorStand => self.tick_armor_stand_body(lp, key),
            Family::ItemFrame => self.tick_item_frame_body(lp, key),
            Family::Painting => self.tick_painting_body(lp, key),
            Family::Cushion => self.tick_cushion_body(lp, key),
            Family::Knot => self.tick_knot_body(lp, key),
            Family::EyeOfEnder => {
                self.tick_eye(lp, key);
                Ok(())
            }
            Family::Hook => self.tick_hook_body(lp, key),
            Family::Bolt => self.tick_bolt_body(lp, key),
            Family::Crystal => self.tick_crystal_body(lp, key),
            Family::Fangs => self.tick_fangs_body(lp, key),
            Family::OminousSpawner => self.tick_ominous_spawner_body(lp, key),
            Family::Cloud => self.tick_cloud_body(lp, key),
            Family::Dragon => self.tick_dragon_body(lp, key),
            // Display, marker and mod-registered rows tick only as an explicit leash knot; the hooks told in the turn are theirs.
            Family::Other => self.tick_explicit_knot_body(lp, key),
            Family::General => self.tick_general_body(lp, key),
        }
    }

    /// The live holder of a continuation's actor, or none once the actor, its level or what the decision relied on changed.
    #[allow(dead_code)]
    pub(in crate::game) fn revalidate_continuation<T: StillHolds>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        continuation: &TurnContinuation<T>,
    ) -> Option<Located> {
        let located = (crate::game::server_side::ServerAtRef { g: self, lp })
            .resolve_exact(continuation.actor)
            .ok()?;
        (located.level == continuation.level && continuation.then.still_holds(self, lp, &located))
            .then_some(located)
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn clean_walk() -> TickWalkState {
        TickWalkState {
            guests_dirty: false,
            world_inputs_dirty: false,
            leash_boats_dirty: false,
            ..TickWalkState::default()
        }
    }

    #[test]
    fn a_heard_item_update_dirties_every_cache_the_listener_could_write() {
        let mut walk = clean_walk();
        walk.invalidate_after_body(Family::Item, true);
        assert!(walk.guests_dirty && walk.world_inputs_dirty && walk.leash_boats_dirty);
    }

    #[test]
    fn an_item_nobody_hears_keeps_the_guest_cache() {
        let mut walk = clean_walk();
        walk.invalidate_after_body(Family::Item, false);
        assert!(!walk.guests_dirty && !walk.world_inputs_dirty && !walk.leash_boats_dirty);
    }

    #[test]
    fn a_heard_update_leaves_other_quiet_families_quiet() {
        let mut walk = clean_walk();
        walk.invalidate_after_body(Family::ArmorStand, true);
        assert!(!walk.guests_dirty);
    }
}
