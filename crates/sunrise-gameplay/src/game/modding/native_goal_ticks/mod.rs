//! The mod goal context of a mob's tick (arismoko/horizon#1077): the reads a
//! goal makes through `GoalContext::host` answer the ticking mob itself, the
//! player the tick sees and the tick's snapshot of the other entities — the
//! entity lookups and snapshot-backed reads are the view's own (generated
//! below), entity data the snapshot does not carry is refused its typed
//! refusal, and every other backend read — the level's own (blocks, tags,
//! recipes, settings), time, height, weather, block entities — forwards to
//! the real backend of the game host the view carries. The writes a goal
//! makes apply to the mob in hand through the engine's own paths
//! (`nav_move_to`, `ai.target`), behind the same input boundaries the mob
//! handles take, and the write handles a `ServerHost` takes do not exist here.

use crate::game::ServerGame;
use mod_api::{
    BehaviorCxBackend, EntityId, EntityRef, EntityTags, GoalCxBackend, Host, Incarnation,
    LivingRef, MobRef, PlayerRef, RandomSource,
    content::crash::{ModCall, enter_native_mod},
};
use sunrise_core::geometry::{Axis, Vec3};
use sunrise_core::random::RandomSource as EngineRandom;
use sunrise_sim::mobs::{
    self, Mob, MobRead, MobSyncedRef, MobWorld, Seen, TargetInfo, Who,
    part_goals::{BehaviorOp, GoalOp},
};
use sunrise_sim::store::base::{BaseFlags, EntityBase};
mod live_backend;
mod live_entity;
#[cfg(test)]
pub(super) use live_entity::test_goal_pick;
mod live_living;
mod live_merchant;
mod live_mob;
mod live_support;
mod live_vehicle;

/// What a mod goal runs with: the mob in hand, the tick's `MobWorld` (the
/// [`mobs::part_goals::GoalHost`], the snapshot and the player view ride on
/// it) and the game host behind the tick, for the reads that are the level's
/// own. The writes apply to the mob itself; the synced slots are read as the tick holds them.
pub struct GoalCx<'a, 'w> {
    pub m: &'a mut Mob,
    pub base: &'a mut EntityBase,
    pub synced: MobSyncedRef<'a>,
    pub w: &'a MobWorld<'w>,
    pub host: &'a dyn Host,
}

/// What a handle names in the goal view: the ticking mob itself, the player
/// the tick sees, another mob in the snapshot, or the separately simulated
/// dragon. The ticking mob's own id never consults the taken list — the
/// exception that makes any mob handle resolve in its own tick (#29's limit).
pub enum Resolved<'a> {
    Own,
    Player,
    Live(MobRead<'a>),
    Seen(&'a Seen),
    Dragon(TargetInfo),
    /// Removed, or a mob outside the snapshot-only view (for example a spawn
    /// buffered while the pass holds its list). Authoritative over the game
    /// host behind the tick. A dead-but-present snapshot row still resolves.
    Unavailable,
}

/// The handle of the non-player entity of wire id `id`.
fn entity_handle(epoch: mod_api::WorldEpoch, id: u32) -> Option<EntityRef> {
    Some(EntityRef::new(
        epoch,
        EntityId::new(id)?,
        Incarnation::ENTITY,
    ))
}

impl GoalCx<'_, '_> {
    /// Resolve `entity` in the tick's view. Missing snapshot mobs and removed
    /// rows are authoritatively unavailable; None leaves ordinary game-host
    /// fallback for stale or foreign handles, non-mob entities and players the
    /// tick does not stand in. The identity captured where it lent its
    /// player view names it — the game's own player, or the guest a server's
    /// mob sees — and a fake player resolves as none.
    fn resolve(&self, entity: EntityRef) -> Option<Resolved<'_>> {
        let host = self.w.goal_host?;
        if host.epoch() != Some(entity.epoch()) {
            return None;
        }
        let id = entity.id().get();
        let exact = entity.incarnation() == Incarnation::ENTITY;
        if exact && id == self.base.id.get() {
            return Some(Resolved::Own);
        }
        if self.w.selected_player().is_some()
            && self
                .w
                .selected_player_identity()
                .is_some_and(|(_, player)| player == id)
        {
            return Some(Resolved::Player);
        }
        if !exact {
            return None;
        }
        if let Some((dragon, info)) = self.w.dragon
            && dragon == id
        {
            return Some(Resolved::Dragon(info));
        }
        if let Some(mobs) = self.w.live_mobs {
            // When the tick has a live view, it is authoritative. Falling
            // back to an older snapshot here would resurrect a stale handle.
            return match mobs.find(id) {
                Some(read) if read.is_removed() => Some(Resolved::Unavailable),
                Some(read) => Some(Resolved::Live(read)),
                None => None,
            };
        }
        let others = self.w.others;
        let seen = match self.w.others_index {
            Some(index) => index.get(&id).map(|&slot| &others[slot as usize]),
            None => others.iter().find(|s| s.id == id),
        };
        match seen {
            Some(seen) if seen.removed => Some(Resolved::Unavailable),
            Some(seen) => Some(Resolved::Seen(seen)),
            // The snapshot is authoritative for mobs on this path. A spawn
            // buffered in Game after the list was lifted can already have a
            // resident handle, but it is not part of this pass's view. Classify
            // only the missing entity: other players and non-mob entities must
            // retain their ordinary game-host fallback. The live_mobs path
            // above, and dispatch directly on Game, do not use this rule.
            None if self.host.mob(entity).is_some() => Some(Resolved::Unavailable),
            None => None,
        }
    }

    // --- the entity lookups the generated Host impl forwards to ----------

    /// The ticking mob in hand beside its base and synced slots.
    pub(super) fn own(&self) -> MobRead<'_> {
        MobRead {
            mob: &*self.m,
            base: &*self.base,
            synced: self.synced,
        }
    }

    /// The ticking mob's own handle, as both the goal and the behavior
    /// context build it: the goal host's epoch around the mob in hand.
    fn mob_handle(&self) -> MobRef {
        let host = self
            .w
            .goal_host
            .expect("a goal context is built only where a goal host is");
        let epoch = host.epoch().expect("a goal host is built only in a world");
        MobRef::new(
            entity_handle(epoch, self.base.id.get()).expect("a mob's entity id is non-zero"),
        )
    }

    /// `Host::entity`: the id resolves in the tick's view — the ticking mob,
    /// the player it sees, a mob of the snapshot, the dragon — or none.
    pub fn lookup_entity(&self, id: u32) -> Option<EntityRef> {
        let host = self.w.goal_host?;
        let epoch = host.epoch()?;
        let entity = entity_handle(epoch, id)?;
        match self.resolve(entity) {
            Some(Resolved::Own | Resolved::Live(..) | Resolved::Seen(_) | Resolved::Dragon(_)) => {
                Some(entity)
            }
            // A player's handle carries the body's incarnation: the host mints it.
            Some(Resolved::Player) => self.host.entity(id),
            // An unavailable mob is the view's own answer: never ask the host.
            Some(Resolved::Unavailable) => None,
            None => self.host.entity(id),
        }
    }

    /// `Host::living`: the handle resolves in the tick's view.
    pub fn lookup_living(&self, entity: EntityRef) -> Option<LivingRef> {
        match self.resolve(entity) {
            Some(Resolved::Unavailable) => None,
            Some(_) => Some(LivingRef::new(entity)),
            None => self.host.living(entity),
        }
    }

    /// `Host::mob`: the handle resolves in the tick's view as a mob — the
    /// ticking mob, a snapshot mob, the dragon — but never a player: a player
    /// is no `MobRef`, as the write handle's own narrowing refuses it.
    pub(in crate::game::server_side) fn lookup_mob(&self, entity: EntityRef) -> Option<MobRef> {
        match self.resolve(entity) {
            Some(Resolved::Player | Resolved::Unavailable) => None,
            Some(_) => Some(MobRef::new(entity)),
            None => self.host.mob(entity),
        }
    }

    /// `Host::player`: resolve any online player, including the one the tick
    /// sees, by UUID through the game's own record handles.
    pub fn lookup_player(&self, uuid: u128) -> Option<PlayerRef> {
        self.host.player(uuid)
    }

    /// `Host::item_entity`: items remain in the game during mob ticks.
    pub(in crate::game::server_side) fn lookup_item_entity(
        &self,
        entity: EntityRef,
    ) -> Option<mod_api::ItemEntityRef> {
        self.host.item_entity(entity)
    }

    /// `Host::block_entity`: block entities live in the world's chunks, which
    /// the tick does not take out — the game host answers for them.
    pub(in crate::game::server_side) fn lookup_block_entity(
        &self,
        level: mod_api::LevelRef,
        pos: [i32; 3],
    ) -> Option<mod_api::BlockEntityRef> {
        self.host.block_entity(level, pos)
    }

    /// The entity's position, or None where unresolvable.
    fn position(&self, entity: EntityRef) -> Option<sunrise_core::geometry::Vec3> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.base.position()),
            Resolved::Live(read) => Some(read.base.position()),
            Resolved::Player => self.w.selected_player().map(|p| p.position),
            Resolved::Seen(seen) => Some(seen.position),
            Resolved::Dragon(info) => Some(info.position),
            Resolved::Unavailable => None,
        }
    }

    // --- the snapshot-backed reads the generated view forwards to ----------

    fn r_entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        self.position(entity).map(|p| [p.x, p.y, p.z])
    }

    fn r_entity_block_position(&self, entity: EntityRef) -> Option<[i32; 3]> {
        self.position(entity)
            .map(|p| [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32])
    }

    fn r_entity_delta_movement(&self, entity: EntityRef) -> Option<[f64; 3]> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.base.velocity),
            Resolved::Live(read) => Some(read.base.velocity),
            Resolved::Player => self.w.selected_player().map(|p| p.velocity),
            Resolved::Seen(seen) => Some(seen.velocity),
            Resolved::Dragon(_) => None,
            Resolved::Unavailable => None,
        }
        .map(|v| [v.x, v.y, v.z])
    }

    fn r_entity_rotation(&self, entity: EntityRef) -> Option<[f32; 2]> {
        match self.resolve(entity)? {
            // `getYRot` and `getXRot`: the snapshot carries no pitch and a
            // player's view no pitch either, so only the mob in hand answers.
            Resolved::Own => Some([self.base.yaw, self.base.pitch]),
            Resolved::Live(read) => Some([read.yaw(), read.pitch()]),
            _ => None,
        }
    }

    fn r_entity_head_yaw(&self, entity: EntityRef) -> Option<f32> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.m.head_yaw),
            Resolved::Live(read) => Some(read.mob.head_yaw),
            Resolved::Player => self.w.selected_player().map(|p| p.yaw),
            // `Seen::yaw` is the body's, not the head's.
            Resolved::Seen(_) | Resolved::Dragon(_) | Resolved::Unavailable => None,
        }
    }

    fn r_entity_body_yaw(&self, entity: EntityRef) -> Option<f32> {
        match self.resolve(entity)? {
            Resolved::Own if !self.own().is_removed() => Some(self.m.body_yaw),
            Resolved::Live(read) => Some(read.mob.body_yaw),
            Resolved::Player | Resolved::Dragon(_) => entity.body_yaw(self.host),
            _ => None,
        }
    }

    fn r_entity_bounding_box(&self, entity: EntityRef) -> Option<[[f64; 3]; 2]> {
        let bounds = match self.resolve(entity)? {
            Resolved::Own => self.m.bounds(self.base),
            Resolved::Live(read) => read.mob.bounds(read.base),
            Resolved::Player => self.w.selected_player().map(|p| p.bounds)?,
            Resolved::Seen(seen) => seen.bounds,
            Resolved::Dragon(info) => info.bounds,
            Resolved::Unavailable => return None,
        };
        let axes = [Axis::X, Axis::Y, Axis::Z];
        Some([axes.map(|a| bounds.min(a)), axes.map(|a| bounds.max(a))])
    }

    fn r_entity_eye_height(&self, entity: EntityRef) -> Option<f64> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.m.eye_y(self.base) - self.base.position().y),
            Resolved::Live(read) => Some(read.mob.eye_y(read.base) - read.base.position().y),
            Resolved::Player => self.w.selected_player().map(|p| p.eye[1] - p.position.y),
            Resolved::Seen(seen) => Some(seen.eye_y - seen.position.y),
            Resolved::Dragon(info) => Some(info.eye_y - info.position.y),
            Resolved::Unavailable => None,
        }
    }

    fn r_entity_eye_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        match self.resolve(entity)? {
            Resolved::Own => {
                let y = self.m.eye_y(self.base);
                Some([self.base.position().x, y, self.base.position().z])
            }
            Resolved::Player => self.w.selected_player().map(|p| p.eye),
            Resolved::Live(read) => Some([
                read.base.position().x,
                read.mob.eye_y(read.base),
                read.base.position().z,
            ]),
            Resolved::Seen(seen) => Some([seen.position.x, seen.eye_y, seen.position.z]),
            Resolved::Dragon(info) => Some([info.position.x, info.eye_y, info.position.z]),
            Resolved::Unavailable => None,
        }
    }

    fn r_entity_distance_to_sqr(&self, entity: EntityRef, pos: [f64; 3]) -> Option<f64> {
        self.position(entity).map(|p| {
            (p.x - pos[0]).mul_add(p.x - pos[0], 0.0)
                + (p.y - pos[1]).mul_add(p.y - pos[1], 0.0)
                + (p.z - pos[2]).mul_add(p.z - pos[2], 0.0)
        })
    }

    fn r_entity_on_ground(&self, entity: EntityRef) -> Option<bool> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.base.flags.contains(BaseFlags::ON_GROUND)),
            Resolved::Live(read) => Some(read.base.flags.contains(BaseFlags::ON_GROUND)),
            // Not carried by the snapshot or a player's view.
            _ => None,
        }
    }

    fn r_entity_kind(&self, entity: EntityRef) -> Option<mod_api::EntityTypeKey> {
        match self.resolve(entity)? {
            // The snapshot carries the species, not its type id.
            Resolved::Own => mod_api::__private::resolved_entity_type_key(&self.m.kind.id),
            Resolved::Live(read) => mod_api::__private::resolved_entity_type_key(&read.mob.kind.id),
            _ => None,
        }
    }

    fn r_living_health(&self, living: LivingRef) -> Option<f32> {
        match self.resolve(living.entity())? {
            Resolved::Own => Some(self.synced.health()),
            Resolved::Live(read) => Some(read.synced.health()),
            Resolved::Seen(seen) => Some(seen.health),
            // A player's view carries no health.
            _ => None,
        }
    }

    fn r_living_max_health(&self, living: LivingRef) -> Option<f32> {
        match self.resolve(living.entity())? {
            Resolved::Own => Some(self.m.attrs.max_health),
            Resolved::Live(read) => Some(read.mob.attrs.max_health),
            // Not carried by the snapshot.
            _ => None,
        }
    }

    fn r_living_alive(&self, living: LivingRef) -> Option<bool> {
        match self.resolve(living.entity())? {
            Resolved::Own => Some(self.synced.alive()),
            Resolved::Live(read) => Some(read.synced.alive()),
            Resolved::Player => self.w.selected_player().map(|p| p.alive),
            Resolved::Seen(seen) => Some(seen.alive),
            Resolved::Dragon(info) => Some(info.alive),
            Resolved::Unavailable => None,
        }
    }
}

/// The ticking mob's own random, as its goals draw from it: each draw is the engine's, in the
/// mob's order.
impl RandomSource for GoalCx<'_, '_> {
    fn next_int(&mut self) -> i32 {
        EngineRandom::next_int(&mut self.m.random)
    }
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        EngineRandom::next_int_bound(&mut self.m.random, bound).unwrap_or(0)
    }
    fn next_long(&mut self) -> i64 {
        EngineRandom::next_long(&mut self.m.random)
    }
    fn next_boolean(&mut self) -> bool {
        EngineRandom::next_boolean(&mut self.m.random)
    }
    fn next_float(&mut self) -> f32 {
        EngineRandom::next_float(&mut self.m.random)
    }
    fn next_double(&mut self) -> f64 {
        EngineRandom::next_double(&mut self.m.random)
    }
    fn next_gaussian(&mut self) -> f64 {
        EngineRandom::next_gaussian(&mut self.m.random)
    }
}

impl GoalCxBackend for GoalCx<'_, '_> {
    fn host(&self) -> &dyn Host {
        self
    }

    fn mob(&self) -> MobRef {
        self.mob_handle()
    }

    fn random(&mut self) -> &mut dyn RandomSource {
        self
    }

    fn move_to(&mut self, at: [f64; 3], speed: f64) -> bool {
        // The navigation handle's own boundary: numbers the pathfinder does
        // not take refuse here as they refuse there.
        if !super::native_mob_navigation::navigation_move_accepts(at, speed) {
            return false;
        }
        self.m
            .nav_move_to(self.base, self.synced, self.w, at, speed)
    }

    fn move_to_path(
        &mut self,
        path: Vec<mod_api::PathNode>,
        speed: f64,
    ) -> Result<(), mod_api::MoveToPathError> {
        // The handle's own boundary, the same one `MobRef::move_to_path` takes.
        if !super::native_mob_navigation::supplied_path_accepts(&path, speed) {
            return Err(mod_api::MoveToPathError::NotFinite);
        }
        let nodes: Vec<[f64; 3]> = path.iter().map(|n| [n.x, n.y, n.z]).collect();
        let followed = self
            .m
            .nav_move_to_supplied(self.base, self.synced, self.w, &nodes, speed);
        super::native_mob_navigation::supplied_path_refusal(followed)
    }

    fn stop_navigation(&mut self) {
        self.m.nav_stop();
    }

    fn look_at(&mut self, at: [f64; 3]) {
        // The look control's boundary, as the navigation handle takes it.
        if super::native_mob_navigation::navigation_look_accepts(at) {
            self.m.look_at(at);
        }
    }

    fn set_target(&mut self, target: Option<LivingRef>) -> bool {
        // The write handle's own setter refusals, the one rule it asks too
        // (#1175): the brain-backed species and the three whose setter side
        // effects are not modeled.
        if self.m.refuses_set_target(self.base) {
            return false;
        }
        let who = match target {
            None => None,
            Some(living) => match self.resolve(living.entity()) {
                Some(Resolved::Own) => {
                    // The write handle applies its rules to any target, the
                    // mob itself included: the same facts, from the mob in
                    // hand.
                    if !self.m.valid_target(
                        self.synced,
                        self.w,
                        &mobs::goals::TargetFacts::Mob {
                            id: self.base.id.get(),
                            species: self.m.species(),
                            alive: self.synced.alive(),
                            invulnerable: self.own().invulnerable(),
                            baby: self.m.is_baby(),
                        },
                    ) {
                        return false;
                    }
                    Some(Who::Mob(self.base.id.get()))
                }
                Some(Resolved::Player) => {
                    // The write handle's player rules over the tick's view,
                    // through the same valid-target rule set (#1175).
                    let Some(p) = self.w.selected_player() else {
                        return false;
                    };
                    if !self.m.valid_target(
                        self.synced,
                        self.w,
                        &mobs::goals::TargetFacts::Player {
                            alive: p.alive,
                            invulnerable: p.invulnerable,
                            creative: p.creative,
                            spectator: p.spectator,
                            uuid: p.uuid,
                        },
                    ) {
                        return false;
                    }
                    Some(Who::Player)
                }
                Some(Resolved::Seen(seen)) => {
                    // `asValidTarget` over the snapshot's facts of the target,
                    // the same rule set the write handle asks.
                    if !self.m.valid_target(
                        self.synced,
                        self.w,
                        &mobs::goals::TargetFacts::Mob {
                            id: seen.id,
                            species: seen.species,
                            alive: seen.alive,
                            invulnerable: seen.invulnerable,
                            baby: seen.baby,
                        },
                    ) {
                        return false;
                    }
                    Some(Who::Mob(seen.id))
                }
                Some(Resolved::Live(read)) => {
                    if !self.m.valid_target(
                        self.synced,
                        self.w,
                        &mobs::goals::TargetFacts::Mob {
                            id: read.base.id.get(),
                            species: read.mob.species(),
                            alive: read.synced.alive(),
                            invulnerable: read.invulnerable(),
                            baby: read.mob.is_baby(),
                        },
                    ) {
                        return false;
                    }
                    Some(Who::Mob(read.base.id.get()))
                }
                Some(Resolved::Dragon(_) | Resolved::Unavailable) | None => return false,
            },
        };
        matches!(
            self.m.set_ai_target(self.base, self.synced, self.w, who),
            mobs::TargetChange::Set(_)
        )
    }

    fn jump(&mut self) {
        // `JumpControl.jump`: the wish the control consumes on the mob's next
        // own tick (it assigns `jumping` from `jump` there), as the mob jump
        // handle writes it.
        self.m.ai.jump = true;
    }

    fn delta_movement(&self) -> [f64; 3] {
        let v = self.base.velocity;
        [v.x, v.y, v.z]
    }

    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        // `Entity.setDeltaMovement`: a vector that is not finite is not
        // stored. No sync is forced: as for vanilla's goals, the tracker
        // sends the motion on its own schedule.
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        let [x, y, z] = velocity;
        self.base.velocity = Vec3::new(x, y, z);
        true
    }

    fn add_delta_movement(&mut self, delta: [f64; 3]) -> bool {
        // `Entity.addDeltaMovement`: a delta that is not finite is not
        // added, and `setDeltaMovement` refuses a sum that overflows.
        let v = self.base.velocity;
        let sum = [v.x + delta[0], v.y + delta[1], v.z + delta[2]];
        delta.iter().all(|d| d.is_finite()) && self.set_delta_movement(sum)
    }
}

impl BehaviorCxBackend for GoalCx<'_, '_> {
    fn host(&self) -> &dyn Host {
        self
    }

    fn mob(&self) -> MobRef {
        self.mob_handle()
    }

    fn walk_target(&self) -> Option<mod_api::BrainWalkTarget> {
        mobs::mod_behaviors::walk_target(self.m, self.w)
    }

    fn look_target(&self) -> Option<[f64; 3]> {
        mobs::mod_behaviors::look_target(self.m, self.w)
    }

    fn attack_target(&self) -> Option<LivingRef> {
        // The brain's own target read through the engine's path, the handle
        // resolved in the tick's view.
        let host = self.w.goal_host?;
        let epoch = host.epoch()?;
        if self.m.species() == mobs::Species::Warden {
            let id = mobs::warden::brain_target_id(self.m)?;
            return self.lookup_living(entity_handle(epoch, id)?);
        }
        let entity = match mobs::ai::brain_target(self.m, self.base)?? {
            Who::Mob(id) => entity_handle(epoch, id)?,
            Who::Player => self.host.entity(self.w.player_identity?.1)?,
        };
        match self.resolve(entity)? {
            Resolved::Unavailable => None,
            Resolved::Own
            | Resolved::Player
            | Resolved::Live(_)
            | Resolved::Seen(_)
            | Resolved::Dragon(_) => Some(LivingRef::new(entity)),
        }
    }

    fn set_brain_target(&mut self, target: Option<LivingRef>) -> bool {
        // The write handle's own setter rules, over the tick's view: the mob
        // itself, the player it sees, or another live/snapshot mob.
        let who = match target {
            None => None,
            Some(living) => match self.resolve(living.entity()) {
                Some(Resolved::Own) => Some(Who::Mob(self.base.id.get())),
                Some(Resolved::Player) => Some(Who::Player),
                Some(Resolved::Seen(seen)) => Some(Who::Mob(seen.id)),
                Some(Resolved::Live(read)) => Some(Who::Mob(read.base.id.get())),
                Some(Resolved::Dragon(_) | Resolved::Unavailable) | None => return false,
            },
        };
        mobs::ai::set_brain_target(
            self.m,
            self.base,
            who,
            target.map(|t| t.entity().id().get()),
        )
    }

    fn set_walk_target(&mut self, at: [i32; 3], speed: f64, close: i32) {
        mobs::mod_behaviors::set_walk_target(self.m, at, speed, close)
    }
}

macro_rules! impl_goal_host {
    ($view:ty) => {
        impl mobs::part_goals::GoalHost for $view {
            fn epoch(&self) -> Option<mod_api::WorldEpoch> {
                self.g.common.native_lifecycle.epoch()
            }

            fn merchant_is_live(&self, base: &EntityBase) -> bool {
                self.g.common.is_logical_server() && !base.is_removed()
            }

            fn merchant_offers_lent(
                &self,
                mob: &Mob,
                base: &EntityBase,
            ) -> Option<Vec<mod_api::MerchantOffer>> {
                use sunrise_gameplay_common::game::api_values::TryIntoApi;
                self.g
                    .merchant_read_lent(self.lp, base.id.get(), mob, |offers, _, _| {
                        offers.try_into_api().ok()
                    })
            }

            fn merchant_trading_player_lent(
                &self,
                _mob: &Mob,
                base: &EntityBase,
            ) -> Option<mod_api::PlayerRef> {
                let conn = self.g.lan_trade_conn(self.lp, base.id.get())?;
                self.g.player(&*self.lp, self.g.lan_trade_player(conn)?)
            }

            fn merchant_trade_state_lent(&self, mob: &Mob, base: &EntityBase) -> (i32, i32) {
                self.g
                    .merchant_read_lent(self.lp, base.id.get(), mob, |_, xp, level| (xp, level))
            }

            fn visit_player_passenger_seats(
                &self,
                vehicle: u32,
                visit: &mut dyn FnMut(i64, u32) -> bool,
            ) -> bool {
                self.g.any_player_passenger_seat(&*self.lp, vehicle, visit)
            }

            fn next_passenger_seat(&self, vehicle: u32, after: Option<u32>) -> Option<u32> {
                ServerGame::next_passenger_seat(self.g, &*self.lp, vehicle, after)
            }

            fn passenger_vehicle(&self, rider: u32) -> Option<u32> {
                self.g.seated_passenger_vehicle(&*self.lp, rider)
            }

            fn mob_dismount_location(
                &self,
                vehicle: Option<(&Mob, &EntityBase)>,
                vehicle_id: u32,
                rider: Option<MobRead<'_>>,
                passenger: EntityRef,
            ) -> Option<[f64; 3]> {
                self.g
                    .scoped_mob_dismount_location(&*self.lp, vehicle, vehicle_id, rider, passenger)
            }

            fn mob_player_controls(&self, mob: &Mob, player: u32) -> bool {
                let Some(target) = self
                    .g
                    .server_mint_entity(&*self.lp, player)
                    .and_then(|entity| self.g.native_entity_target(&*self.lp, entity))
                else {
                    return false;
                };
                matches!(
                    target,
                    super::commands::Target::Player | super::commands::Target::Guest(_)
                ) && self.g.native_player_controls(&*self.lp, mob, target)
            }

            fn mob_tags(&self, _mob: &Mob, base: &EntityBase) -> Option<EntityTags<'_>> {
                Some(
                    self.g
                        .saved_entity_tags(&*self.lp, super::commands::Target::Mob(base.id.get())),
                )
            }

            fn mob_name(
                &self,
                mob: MobRead<'_>,
                actor: MobRead<'_>,
                world: &MobWorld<'_>,
            ) -> String {
                let command_name = mob.mob.command_name(mob.synced);
                let name = match self.g.mob_team_scoped(&*self.lp, mob, actor, world) {
                    Some(team) => team.formatted_name(command_name),
                    None => command_name,
                };
                name.plain()
            }

            fn mob_added_to_level(&self, _mob: &Mob, base: &EntityBase) -> bool {
                self.lp
                    .common
                    .lv
                    .store
                    .by_id(base.id)
                    .and_then(|occupant| occupant.entity_key())
                    .is_some()
            }

            fn mob_portal_cooldown(&self, _mob: &Mob, base: &EntityBase) -> i32 {
                self.lp
                    .lv
                    .portal_states
                    .entities
                    .get(&base.id.get())
                    .map_or(0, |p| p.cooldown)
            }

            fn mob_invulnerable_to_damage(&self, mob: MobRead<'_>, damage_type: &str) -> bool {
                self.g
                    .mob_query_invulnerable(&*self.lp, mob.mob, mob.base, mob.synced, damage_type)
            }

            fn mob_can_use_portal(&self, mob: MobRead<'_>) -> bool {
                self.g.mob_portal_eligible(&*self.lp, mob)
            }

            fn mob_is_climbing(&self, mob: MobRead<'_>) -> bool {
                self.g.native_mob_is_climbing(&*self.lp, mob)
            }

            fn mob_attacker_elsewhere(&self, attacker: u32) -> Option<EntityRef> {
                self.g.credited_elsewhere(&*self.lp, attacker)
            }

            fn mob_in_other_level(&self, entity: EntityRef) -> bool {
                self.g.common.native_lifecycle.epoch() == Some(entity.epoch())
                    && NativeEntityRefsCommonGameExt5::mob_in_other_level(
                        self.g,
                        &*self.lp,
                        entity.id().get(),
                    )
                    .is_some()
            }

            fn living_last_hurt_record(&self, living: LivingRef) -> Option<(u32, i32)> {
                crate::game::ServerGame::living_last_hurt_record(self.g, &*self.lp, living)
            }

            fn mob_player_credit(&self, _mob: &Mob, base: &EntityBase) -> Option<Option<u32>> {
                let credit = self.g.living_credit(&*self.lp, base.id.get())?;
                Some(
                    self.g
                        .resolve_player_credit(&*self.lp, credit)
                        .and_then(|conn| self.g.player_entity_id_by_connection(&*self.lp, conn))
                        .and_then(|id| u32::try_from(id).ok()),
                )
            }

            fn mob_target(
                &self,
                mob: MobRead<'_>,
                actor: MobRead<'_>,
                world: &MobWorld<'_>,
            ) -> Option<LivingRef> {
                let base = mob.base;
                if mob.mob.species() == mobs::Species::Warden {
                    let (id, _) =
                        self.g
                            .warden_attack_target(&*self.lp, mob, Some((actor, world)))?;
                    return Some(LivingRef::new(entity_handle(
                        self.g.common.native_lifecycle.epoch()?,
                        id,
                    )?));
                }
                let target = mobs::ai::brain_target(mob.mob, base).unwrap_or(mob.mob.ai.target)?;
                match target {
                    Who::Player => {
                        // Preserve the game's per-mob guest binding: the selected
                        // player for this tick need not be this mob's own target. A
                        // listener's redirect, however, already changed the tick's
                        // selection while the persisted binding is still borrowed.
                        let redirected = world
                            .player_selection
                            .filter(|selection| {
                                base.id == actor.base.id && selection.has_switched()
                            })
                            .and_then(|selection| selection.selected())
                            .map(|player| player.entity_id);
                        let id = match redirected {
                            Some(id) => id,
                            None => {
                                let host = self.g.server.lan.as_ref()?;
                                let inc = self.lp.common.lv.bodies.living(base.key())?.selected?;
                                sunrise_gameplay_common::game::entity_ids::entity_id_bits(
                                    host.hub.guests.by_incarnation(inc)?.entity_id,
                                )
                            }
                        };
                        let entity = self.g.server_mint_entity(&*self.lp, id)?;
                        self.g
                            .native_mob_valid_target(
                                &*self.lp,
                                mob,
                                self.g.native_entity_target(&*self.lp, entity)?,
                            )
                            .then(|| self.g.living(&*self.lp, entity))?
                    }
                    Who::Mob(id) => {
                        // Mob tick temporarily lends the list, so the regular game
                        // lookup cannot see it. The disjoint loan holds live mobs.
                        let other = if id == base.id.get() {
                            mob
                        } else {
                            world.live_mobs?.find(id)?
                        };
                        if other.is_removed() {
                            return None;
                        }
                        let valid = mob.mob.valid_target(
                            mob.synced,
                            world,
                            &mobs::goals::TargetFacts::Mob {
                                id,
                                species: other.mob.species(),
                                alive: other.synced.alive(),
                                invulnerable: other.invulnerable(),
                                baby: other.mob.is_baby(),
                            },
                        );
                        let epoch = self.g.common.native_lifecycle.epoch()?;
                        valid
                            .then(|| entity_handle(epoch, id).map(LivingRef::new))
                            .flatten()
                    }
                }
            }

            fn mob_on_block(&self, mob: &Mob, base: &EntityBase) -> [i32; 3] {
                sunrise_gameplay_common::game::native_entity_motion_values::on_block_position(
                    mob.ground.supporting_block,
                    base.position(),
                )
            }

            fn entities_team_damage_allowed(
                &self,
                entity: EntityRef,
                entity_mob: Option<MobRead<'_>>,
                source: EntityRef,
                source_mob: Option<MobRead<'_>>,
                actor: MobRead<'_>,
                world: &MobWorld<'_>,
            ) -> Option<bool> {
                let own = match entity_mob {
                    Some(mob) => self.g.mob_team_scoped(&*self.lp, mob, actor, world),
                    None => self.g.native_target_team(
                        &*self.lp,
                        self.g.native_entity_target(&*self.lp, entity)?,
                    )?,
                };
                let other = match source_mob {
                    Some(mob) => self.g.mob_team_scoped(&*self.lp, mob, actor, world),
                    None => self.g.native_target_team(
                        &*self.lp,
                        self.g.native_entity_target(&*self.lp, source)?,
                    )?,
                };
                Some(sunrise_game_data::scoreboard::teams_allow_damage(
                    own, other,
                ))
            }

            fn run_goal(
                &self,
                goal: &mut Box<dyn mod_api::Goal>,
                m: &mut Mob,
                base: &mut EntityBase,
                synced: MobSyncedRef<'_>,
                w: &MobWorld<'_>,
                op: GoalOp,
                mod_id: &'static str,
                part: &'static str,
            ) -> Option<bool> {
                let call = match op {
                    GoalOp::CanUse => "goal_can_use",
                    GoalOp::CanContinue => "goal_can_continue",
                    GoalOp::Start => "goal_start",
                    GoalOp::Stop => "goal_stop",
                    GoalOp::Tick => "goal_tick",
                };
                let mut gcx = GoalCx {
                    m,
                    base,
                    synced,
                    w,
                    host: self,
                };
                let mut context = mod_api::GoalContext::new(&mut gcx);
                let _guard = enter_native_mod(ModCall {
                    id: mod_id,
                    hook: call,
                    part: Some(part),
                });
                Some(match op {
                    GoalOp::CanUse => goal.can_use(&mut context),
                    GoalOp::CanContinue => goal.can_continue(&mut context),
                    GoalOp::Start => {
                        goal.start(&mut context);
                        true
                    }
                    GoalOp::Stop => {
                        goal.stop(&mut context);
                        true
                    }
                    GoalOp::Tick => {
                        goal.tick(&mut context);
                        true
                    }
                })
            }

            fn run_behavior(
                &self,
                behavior: &mut Box<dyn mod_api::Behavior>,
                m: &mut Mob,
                base: &mut EntityBase,
                synced: MobSyncedRef<'_>,
                w: &MobWorld<'_>,
                op: BehaviorOp,
                mod_id: &'static str,
                part: &'static str,
            ) -> Option<bool> {
                let call = match op {
                    BehaviorOp::CheckExtraStartConditions => {
                        "behavior_check_extra_start_conditions"
                    }
                    BehaviorOp::Start => "behavior_start",
                    BehaviorOp::CanStillUse => "behavior_can_still_use",
                    BehaviorOp::Tick => "behavior_tick",
                    BehaviorOp::Stop => "behavior_stop",
                };
                // The same view a goal runs on (#824): one boundary, the brain's
                // memories typed on top.
                let mut gcx = GoalCx {
                    m,
                    base,
                    synced,
                    w,
                    host: self,
                };
                let mut context = mod_api::BehaviorCx::new(&mut gcx);
                let _guard = enter_native_mod(ModCall {
                    id: mod_id,
                    hook: call,
                    part: Some(part),
                });
                Some(match op {
                    BehaviorOp::CheckExtraStartConditions => {
                        behavior.check_extra_start_conditions(&mut context)
                    }
                    BehaviorOp::Start => {
                        behavior.start(&mut context);
                        true
                    }
                    BehaviorOp::CanStillUse => behavior.can_still_use(&mut context),
                    BehaviorOp::Tick => {
                        behavior.tick(&mut context);
                        true
                    }
                    BehaviorOp::Stop => {
                        behavior.stop(&mut context);
                        true
                    }
                })
            }
        }
    };
}

impl_goal_host!(crate::game::server_side::ServerAt<'_, '_>);
impl_goal_host!(crate::game::server_side::ServerAtRef<'_, '_>);

impl crate::game::ServerGame<'_> {
    /// Tell `mob_despawn` for a mob the tick holds out of the game. The handle
    /// resolves through the tick's own read view (#795) — the ticking mob
    /// itself, the player it sees and the snapshot of the others — because the
    /// game has lent its mob list to the tick and `Game` itself would answer
    /// nothing for any of them.
    pub(in crate::game::server_side) fn native_mob_despawn_in_tick(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        world: &MobWorld<'_>,
        dimension: &str,
        entity: MobRef,
        kind: &str,
        pos: [f64; 3],
        result: &mut mod_api::Despawn,
    ) {
        // The despawn check needs no mod goal of its own, but the goal view is
        // what resolves a handle in a tick that has lent its list: stand the
        // game in as its goal host for this call only.
        let at = crate::game::server_side::ServerAtRef { g: self, lp };
        let mut world = world.clone();
        world.goal_host = Some(&at as &dyn mobs::part_goals::GoalHost);
        let context = GoalCx {
            m: mob,
            base,
            synced,
            w: &world,
            host: &at,
        };
        sunrise_gameplay_common::game::native_hooks::NativeHookHost { host: &context }
            .native_mob_despawn(dimension, entity, kind, pos, result);
    }
    /// Run `read` against the goal view of `mob`'s tick, as a mod goal reads.
    #[cfg(any(test, feature = "test-support"))]
    pub fn in_goal_view<R>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        read: impl FnOnce(&GoalCx<'_, '_>) -> R,
    ) -> R {
        let at = crate::game::server_side::ServerAtRef { g: self, lp };
        let mut world = at.mob_world_base(&[]);
        world.goal_host = Some(&at as &dyn mobs::part_goals::GoalHost);
        read(&GoalCx {
            m: mob,
            base,
            synced,
            w: &world,
            host: &at,
        })
    }
    /// Dispatch a target change against the mob tick's scoped read view. The
    /// game has lent its mob list to the tick, so using `Game` itself as the
    /// host here would make the actor and other mob handles unresolvable.
    pub fn native_mob_change_target_in_tick(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        world: &MobWorld<'_>,
        is_brain: bool,
        target: Option<Who>,
    ) -> mobs::TargetChange {
        let vanilla = mobs::TargetChange::Set(target);
        if !mod_api::__private::listened(mod_api::HookId::LivingChangeTarget) {
            return vanilla;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return vanilla;
        };
        let original = match target {
            None => None,
            Some(Who::Mob(id)) => {
                let Some(handle) = entity_handle(epoch, id) else {
                    return vanilla;
                };
                Some(LivingRef::new(handle))
            }
            Some(Who::Player) => {
                let Some((_, id)) = world.selected_player_identity() else {
                    return vanilla;
                };
                let Some(handle) = self.server_mint_entity(lp, id) else {
                    return vanilla;
                };
                Some(LivingRef::new(handle))
            }
        };
        let Some(handle) = entity_handle(epoch, base.id.get()) else {
            return vanilla;
        };
        let entity = MobRef::new(handle);
        let at = crate::game::server_side::ServerAtRef { g: self, lp };
        let context = GoalCx {
            m: mob,
            base,
            synced,
            w: world,
            host: &at,
        };
        let mut new_target = original;
        let mut cancel = false;
        sunrise_gameplay_common::game::native_hooks::NativeHookHost { host: &context }
            .native_living_change_target(mod_api::__private::LivingChangeTargetCall {
                mob: entity,
                original_target: original,
                new_target: &mut new_target,
                is_brain,
                cancel: &mut cancel,
            });
        if cancel {
            return mobs::TargetChange::Keep;
        }
        if new_target == original {
            return vanilla;
        }
        let Some(target) = new_target else {
            return mobs::TargetChange::Set(None);
        };
        // A listener can redirect to another real player in this level.
        // Select that player's stable tick view before the caller continues,
        // so `Who::Player` and subsequent AI reads name the same player.
        if target.entity().epoch() == epoch
            && let Some(selection) = world.player_selection
            && selection.get(target.entity().id().get()).is_some()
            && let Some(player) = self.native_entity_target(lp, target.entity())
            && self.native_player_facts(lp, player).is_some()
            && self.native_mob_valid_target(lp, context.own(), player)
            && selection.select(target.entity().id().get())
        {
            return mobs::TargetChange::Set(Some(Who::Player));
        }
        match context.resolve(target.entity()) {
            Some(Resolved::Player) => mobs::TargetChange::Set(Some(Who::Player)),
            Some(Resolved::Own) => mobs::TargetChange::Set(Some(Who::Mob(context.base.id.get()))),
            Some(Resolved::Live(read)) => {
                mobs::TargetChange::Set(Some(Who::Mob(read.base.id.get())))
            }
            Some(Resolved::Seen(seen)) => mobs::TargetChange::Set(Some(Who::Mob(seen.id))),
            Some(Resolved::Dragon(_) | Resolved::Unavailable) | None => mobs::TargetChange::Keep,
        }
    }
}

pub(in crate::game) mod generated {
    // The mob tick's read view (#1077), as the game generates it: the
    // snapshot-backed reads forward to the context's own methods, every other
    // backend read answers its typed refusal.
    include!(concat!(env!("OUT_DIR"), "/mod_api_goal_view_generated.rs"));
}

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
