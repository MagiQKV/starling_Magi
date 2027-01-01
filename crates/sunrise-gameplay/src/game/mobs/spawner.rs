//! Monster spawners in the game: `SpawnerBlockEntity.serverTick` and
//! `clientTick` for every spawner (`mobs::spawner`), the mobs they add, a
//! spawn egg used on one (`SpawnEggItem.useOn`), their events and the mob
//! spinning inside (`SpawnerRenderer`).
use super::natural_spawning::{MadeBody, NewMob};
use super::persist::SpawnTree;
use crate::game::server_side::level_loan::{LevelLoanScope, LoanFault};
use crate::game::server_side::levels::LevelId;
use mod_api::EntityId;
use sunrise_core::nbt::Tag;
use sunrise_core::{
    fast_hash::FxHashMap,
    geometry::Vec3,
    random::{LevelRandom, RandomSource},
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::creatures::SpawnReason;
use sunrise_gameplay_common::game::native_hooks::spawner_active::GameHooks as _;
use sunrise_level::{containers::BlockEntity, world::loan::RandomLoan};
use sunrise_sim::mobs::{
    Mob, MobSyncedWork, Who,
    spawner::{
        SpawnAttempt, SpawnDataExt as _, Spawner, SpawnerAdded, SpawnerEvent, SpawnerExt,
        SpawnerSpawn,
    },
    trial_spawner::{TrialSpawnerExt, TrialState},
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

pub(in crate::game) type Pos = (i32, i32, i32);

/// What a spawner tick decided to add, created once the level is free.
pub enum Planned {
    /// A fresh mob with a provisional ID and any spawner equipment already rolled, and the bodies its finalizeSpawn made.
    Finalized(Box<NewMob>, Vec<MadeBody>),
    /// A configured tree with its root's provisional ID.
    Loaded(SpawnTree, EntityId),
}

/// Lends the level's random to a scope that owns `game` and `lp` until it settles.
pub(in crate::game) fn open_level_random<'s, 'g>(
    game: &'s mut crate::game::ServerGame<'g>,
    lp: &'s mut crate::game::server_side::ServerTurn,
) -> std::result::Result<LevelLoanScope<'s, 'g, RandomLoan>, String> {
    let level = lp.common.lv.dim();
    let id = LevelId::loaded(lp, game, level)
        .ok_or_else(|| format!("{} is not loaded: its random cannot be lent", level.id()))?;
    LevelLoanScope::<RandomLoan>::open(game, lp, id)
        .map_err(|error| format!("the level random cannot be lent: {error:?}"))
}

/// Settles the random loan and yields what its last stretch returned.
pub(in crate::game) fn settle_level_random<R>(
    scope: LevelLoanScope<'_, '_, RandomLoan>,
    ran: std::result::Result<R, LoanFault>,
) -> std::result::Result<R, String> {
    let settled = scope.finish();
    match (ran, settled) {
        (Ok(ran), Ok(())) => Ok(ran),
        (Err(fault), _) | (_, Err(fault)) => {
            Err(format!("the level random was not lent cleanly: {fault:?}"))
        }
    }
}

/// A mob made before admission: its provisional ID in `base.id`, a fresh uuid and cold state.
fn fresh_new_mob(
    l: &super::natural_spawning::GameLevel,
    kind: &std::sync::Arc<sunrise_sim::mobs::MobType>,
    position: Vec3,
    yaw: f32,
    variants: &sunrise_sim::mobs::variants::VariantTables,
) -> NewMob {
    let uuid = sunrise_sim::save::random_uuid();
    let mut base = EntityBase::new(
        l.provisional_id(),
        kind.type_key,
        uuid,
        position,
        DEFAULT_MAX_AIR,
    );
    base.yaw = yaw;
    let mob = Mob::new(kind.clone(), yaw);
    let synced = MobSyncedWork::for_mob(&mob, Some(variants));
    NewMob {
        base,
        cold: ColdBase::new(),
        mob,
        synced,
        rides: Vec::new(),
        created: Vec::new(),
    }
}

/// The attempts of a spawner's non-mob data: draws run loaned, joins and events run parked.
fn run_entity_attempts<'g>(
    scope: &mut LevelLoanScope<'_, 'g, RandomLoan>,
    spawner: &mut Spawner,
    key: Pos,
    cart: Option<u32>,
    (source, active): (Option<mod_api::Spawner>, bool),
    data: &sunrise_sim::mobs::spawner::SpawnData,
    events: &mut Vec<SpawnerEvent>,
) -> std::result::Result<Result<()>, LoanFault> {
    let pos = [key.0, key.1, key.2];
    let none = FxHashMap::default(); // LOOKUP
    let mut delay = false;
    for attempt in 0..spawner.spawn_count.max(0) as u32 {
        let (outcome, accepted) = scope.run(|game, lp, loan| {
            let lp = &*lp;
            let random = &mut loan.random;
            let mut try_one = |game: &crate::game::ServerGame<'_>| {
                let view = crate::game::server_side::ServerAtRef { g: game, lp };
                view.with_natural_level(|level| {
                    level.spawner = source;
                    level.spawner_active = Some(active);
                    let mut spawn = |l: &super::natural_spawning::GameLevel,
                                     _: &mut LevelRandom,
                                     r: &SpawnerSpawn| {
                        l.game.plan_spawner_entity(lp, l, r, attempt)
                    };
                    let outcome =
                        spawner.server_attempt(level, random, pos, data, &mut spawn, events);
                    (outcome, level.take_accepted_spawner_entity())
                })
            };
            if let Some(cart) = cart {
                game.with_held_entity_read(cart, try_one)
            } else {
                try_one(game)
            }
        })?;
        if let Some(tree) = accepted {
            scope.park()?;
            let applied = scope.run_parked(|game, lp| {
                let target = game.spawn_staged_entity_from(
                    lp,
                    tree,
                    crate::game::persist::FreshTree::Spawner,
                );
                // tryAddFreshEntityWithPassengers is true past its UUID check: effects go out even if nothing is resident.
                let placed: Vec<(u32, Target)> = target
                    .filter(|&t| game.target_position(lp, t).is_some())
                    .map(|t| (attempt, t))
                    .into_iter()
                    .collect();
                game.apply_spawner_events(lp, key, std::mem::take(events), &none, &placed, cart)
            })?;
            scope.resume()?;
            if applied.is_err() {
                return Ok(applied);
            }
        }
        match outcome {
            SpawnAttempt::Delay => {
                delay = true;
                break;
            }
            SpawnAttempt::Skipped => {}
            SpawnAttempt::Spawned => delay = true,
        }
    }
    if delay {
        scope.run(|_, _, loan| spawner.delay(&mut loan.random, events))?;
    }
    scope.park()?;
    scope.run_parked(|game, lp| {
        game.apply_spawner_events(lp, key, std::mem::take(events), &none, &[], cart)
    })
}

impl crate::game::ServerGame<'_> {
    /// `EntityType.byString`: the type is in the registry.
    pub(in crate::game) fn entity_type_exists(&self, id: &str) -> bool {
        self.common
            .res
            .rest
            .get()
            .is_some_and(|rest| rest.spawner_types.contains_key(id))
    }
    /// Whether `entity_type_exists` has a registry to answer from.
    pub(in crate::game::server_side) fn entity_types_loaded(&self) -> bool {
        self.common.res.rest.get().is_some()
    }
    /// The server tick of the spawner at `key`. Its client tick comes after
    /// every block entity's (`client_tick_spawners`).
    ///
    /// The caller only reaches this for a `BlockEntity::Spawner`, and changing
    /// the block removes or replaces that entity, so the block is not read
    /// again here.
    pub fn tick_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Result<()> {
        let Some((lease, BlockEntity::Spawner(mut spawner))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return Ok(());
        };
        let result = self.server_tick_spawner(lp, key, &mut spawner);
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::Spawner(spawner));
        result
    }
    pub(in crate::game::server_side) fn server_tick_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        spawner: &mut Spawner,
    ) -> Result<()> {
        self.server_tick_spawner_of(lp, key, spawner, None)
    }
    /// `BaseSpawner.serverTick` at `key`: a spawner block's, or the spawner minecart
    /// `cart` is at (its `broadcastEvent` is an entity event on the cart).
    pub fn server_tick_spawner_of(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        spawner: &mut Spawner,
        cart: Option<u32>,
    ) -> Result<()> {
        // `BaseSpawner.serverTick` does nothing without an alive player in
        // range (`isNearPlayer`, or what a mod's `spawner_active` says) or with the rule off: no
        // level to build for it.
        let at = [key.0, key.1, key.2].map(|c| f64::from(c) + 0.5);
        let range = f64::from(spawner.required_player_range);
        let near = self.alive_player_near(lp, at[0], at[1], at[2], range);
        let identity = |game: &Self| match cart {
            Some(id) => mod_api::Spawner::Minecart {
                entity: mod_api::EntityRef::new(
                    game.lend_epoch(),
                    EntityId::new(id).expect("spawner cart has a nonzero entity id"),
                    mod_api::Incarnation::ENTITY,
                ),
            },
            None => mod_api::Spawner::Block {
                pos: mod_api::BlockPos::new(key.0, key.1, key.2),
            },
        };
        let active = self.spawner_active(lp, || identity(self), near);
        if !active
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWNER_BLOCKS_WORK)
        {
            return Ok(());
        }
        // While its delay counts down, `serverTick` only takes one off it: no
        // level, random or event (a server with hundreds of dungeons near its
        // players built the level for every one of them, every tick).
        if spawner.spawn_delay > 0 {
            spawner.spawn_delay -= 1;
            return Ok(());
        }
        let pos = [key.0, key.1, key.2];
        // Both `mob_spawn_position_check` and `finalize_spawn` receive the typed spawner identity.
        let source = Some(identity(self));
        let mut scope = open_level_random(self, lp)?;
        let ran = scope.run(|game, lp, loan| {
            let lp = &*lp;
            let random = &mut loan.random;
            let mut sequences = std::mem::take(&mut game.server.rand_sequences);
            let mut events = Vec::new();
            let mut planned: Vec<Planned> = Vec::new();
            // Spawn data of a type outside the mob table, whose attempts join one at a time.
            let mut entity_data = None;
            let mut plan = |game: &Self| {
                let view = crate::game::server_side::ServerAtRef { g: game, lp };
                view.with_natural_level(|level| {
                    level.spawner = source;
                    level.spawner_active = Some(active);
                    let data = spawner.begin_server_tick(level, random, pos, &mut events)?;
                    if data
                        .id()
                        .is_some_and(|id| sunrise_sim::mobs::spawner::outside_mob_table(level, &id))
                    {
                        entity_data = Some(data);
                        return None;
                    }
                    let mut spawn = |l: &super::natural_spawning::GameLevel,
                                     rng: &mut LevelRandom,
                                     r: &SpawnerSpawn| {
                        l.game
                            .plan_spawner_mob(lp, l, r, source, &mut planned, rng, &mut sequences)
                    };
                    spawner.server_attempts(level, random, pos, &data, &mut spawn, &mut events);
                    Some(std::mem::take(&mut *level.rides.borrow_mut()))
                })
            };
            let rides = if let Some(cart) = cart {
                game.with_held_entity_read(cart, plan)
            } else {
                plan(game)
            }
            .unwrap_or_default();
            game.server.rand_sequences = sequences;
            (planned, rides, entity_data, events)
        });
        let (planned, rides, entity_data, events) = settle_level_random(scope, ran)?;
        let ids = self.add_planned(lp, planned, rides);
        match entity_data {
            Some(data) => self.spawner_entity_attempts(
                lp,
                spawner,
                key,
                cart,
                (source, active),
                &data,
                events,
            ),
            None => self.apply_spawner_events(lp, key, events, &ids, &[], cart),
        }
    }
    /// `serverTick`'s attempts at spawn data of a type outside the mob table, each over a level
    /// of its own, in vanilla's order: `tryAddFreshEntityWithPassengers` adds the entity and its
    /// passengers (and tells the joins), then `levelEvent(2004)` and `gameEvent(ENTITY_PLACE)`
    /// go out, all before the next attempt reads the level. So that attempt's nearby count and
    /// `noCollision` see them live, and not an entity a join listener kept out. A level is built
    /// per attempt because the join between two attempts needs the game the level borrows.
    fn spawner_entity_attempts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawner: &mut Spawner,
        key: Pos,
        cart: Option<u32>,
        (source, active): (Option<mod_api::Spawner>, bool),
        data: &sunrise_sim::mobs::spawner::SpawnData,
        mut events: Vec<SpawnerEvent>,
    ) -> Result<()> {
        let none = FxHashMap::default(); // LOOKUP
        // What the tick did before its loop (getOrCreateNextSpawnData's block update) goes first.
        self.apply_spawner_events(lp, key, std::mem::take(&mut events), &none, &[], cart)?;
        let mut scope = open_level_random(self, lp)?;
        let ran = run_entity_attempts(
            &mut scope,
            spawner,
            key,
            cart,
            (source, active),
            data,
            &mut events,
        );
        settle_level_random(scope, ran)?
    }
    /// Adds the mobs a spawner tick planned attempt by attempt, as `BaseSpawner.serverTick` does: a finalized mob's own mounts, then it and its riders, each its own `addFreshEntity` ([`Game::add_fresh`]); a configured tree as it loads. The provisional ids map to the real ones in creation order.
    pub fn add_planned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        planned: Vec<Planned>,
        rides: Vec<(EntityId, EntityId)>,
    ) -> FxHashMap<EntityId, EntityId> {
        // LOOKUP
        let mut ids = self.resolve_spawn_ids(lp, [&mut [], &mut []], &rides);
        let mut waiting = rides;
        for plan in planned {
            match plan {
                Planned::Finalized(mut primary, mut made) => {
                    self.assign_spawn_ids(
                        std::iter::once(&mut *primary).chain(made.iter_mut().map(|m| &mut m.body)),
                        &mut ids,
                    );
                    for (
                        _,
                        NewMob {
                            base,
                            cold,
                            mob,
                            synced,
                            ..
                        },
                    ) in MadeBody::add_order(*primary, made)
                    {
                        let id = base.id.get();
                        let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
                        self.seat_ready_spawn_rides(lp, &mut waiting, &ids);
                        if !self.add_fresh(lp, key, id) {
                            let real = |p: EntityId| ids.get(&p).copied().unwrap_or(p).get();
                            waiting.retain(|&(vehicle, rider)| {
                                real(vehicle) != id && real(rider) != id
                            });
                        }
                    }
                    self.seat_ready_spawn_rides(lp, &mut waiting, &ids);
                }
                Planned::Loaded(tree, key) => {
                    let before = self.server.next_entity;
                    ids.insert(
                        key,
                        EntityId::new(tree.install(lp, self))
                            .expect("an installed spawn tree has a nonzero entity id"),
                    );
                    self.lan_add_joined_since(lp, before);
                }
            }
        }
        ids
    }
    /// Seats the spawn rides (vehicle, rider) whose bodies are both in the level now, in seat order ([`seat_in_order`](super::finalize_spawn::seat_in_order)), ids mapped through `ids`; the others stay in `waiting`.
    fn seat_ready_spawn_rides(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        waiting: &mut Vec<(EntityId, EntityId)>,
        ids: &FxHashMap<EntityId, EntityId>, // LOOKUP
    ) {
        let placed = |lp: &crate::game::server_side::ServerTurn, p: EntityId| {
            (lp.common.lv.store)
                .by_id(ids.get(&p).copied().unwrap_or(p))
                .is_some()
        };
        super::finalize_spawn::seat_in_order(
            &mut (&mut *self, &mut *lp),
            waiting,
            |&(vehicle, _)| vehicle,
            |(_, lp), &(vehicle, rider)| placed(lp, vehicle) && placed(lp, rider),
            |(game, lp), ride| game.seat_spawn_rides(lp, std::slice::from_ref(&ride), ids),
        );
    }
    /// Decode the configured tree and assign its root a provisional ID.
    pub(super) fn load_configured_entity(
        &self,
        l: &super::natural_spawning::GameLevel,
        entity: &sunrise_core::nbt::Compound,
        position: [f64; 3],
        yaw: f32,
    ) -> Option<(SpawnTree, EntityId)> {
        let mut tag = entity.clone();
        // Only structure placement can request deferred vanilla finalization.
        tag.remove_str("sunrise:finalize");
        tag.insert(
            "Rotation".into(),
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(0f32.to_bits())]),
        );
        let mut tag = Tag::Compound(tag);
        // The placement callback applies to the whole passenger tree.
        super::commands::place_summoned(&mut tag, position);
        if !self.retain_feature_eligible_entity_tree(&mut tag) {
            return None;
        }
        let mut tree = SpawnTree::decode(self, tag)?;
        tree.root_mob_mut()?;
        Some((tree, l.provisional_id()))
    }
    /// The spawner's `loadEntityRecursive` and `tryAddFreshEntityWithPassengers` of a mob, ahead of its insertion.
    pub fn plan_spawner_mob(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        l: &super::natural_spawning::GameLevel,
        r: &SpawnerSpawn,
        source: Option<mod_api::Spawner>,
        planned: &mut Vec<Planned>,
        random: &mut impl RandomSource,
        sequences: &mut sunrise_items::random_sequences::RandomSequences,
    ) -> Option<SpawnerAdded> {
        let kind = self.common.res.mob_types().get(r.id)?;
        let mut plan = if r.finalize {
            // The mob a listened position check created, else a new one.
            let new = match l.take_checked(r.id, r.position, r.yaw) {
                Some(new) => new,
                None => {
                    let [x, y, z] = r.position;
                    fresh_new_mob(l, kind, Vec3::new(x, y, z), r.yaw, self.world_variants())
                }
            };
            Planned::Finalized(Box::new(new), Vec::new())
        } else {
            // Trial spawners skip the position check, so their tree loads here.
            let (tree, key) = match l.take_checked_tree() {
                Some(tree) => (tree, l.provisional_id()),
                None => self.load_configured_entity(l, r.entity, r.position, r.yaw)?,
            };
            Planned::Loaded(tree, key)
        };
        let mut made = Vec::new();
        let (base, cold, mob, synced, tag) = match &mut plan {
            Planned::Finalized(new, _) => {
                let NewMob {
                    base,
                    cold,
                    mob,
                    synced,
                    ..
                } = &mut **new;
                (base, cold, mob, synced, None)
            }
            Planned::Loaded(tree, key) => {
                let (base, cold, mob, synced, tag) = tree.root_mob_mut()?;
                base.id = *key;
                (base, cold, mob, synced, Some(tag))
            }
        };
        let reason = if r.trial {
            SpawnReason::TrialSpawner
        } else {
            SpawnReason::Spawner
        };
        // Lend the configured NBT tags so the hook can remove them as well as add tags.
        let configured_tags = tag.as_deref().and_then(|tag| {
            mod_api::__private::listened(mod_api::HookId::FinalizeSpawn).then(|| {
                match tag.get("Tags") {
                    Some(Tag::List(tags)) => tags
                        .iter()
                        .filter_map(|tag| sunrise_sim::save::text(Some(tag)))
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                }
            })
        });
        if let Some(given) = &configured_tags {
            mob.extra.spawn_tags.clone_from(given);
        }
        let mut group = None;
        let (decision, difficulty) =
            self.finalize_spawn_event(lp, base, cold, mob, synced, reason, source, &mut group);
        // The event always runs for a spawner, even when vanilla initialization is skipped.
        if r.finalize && !decision.skip_initialization {
            let mut level = super::natural_spawning::PassLevel::new(lp, l);
            let mut cx = sunrise_sim::mobs::finalize::Ctx {
                level: &mut level,
                random,
                difficulty,
                created: Vec::new(),
                rides: Vec::new(),
                jockey_rider: None,
            };
            sunrise_sim::mobs::finalize::finalize(&mut cx, base, cold, mob, synced, reason, group);
            if decision.veto_admission {
                l.rides.borrow_mut().retain(|&(_, rider)| rider != base.id);
            } else {
                let mut pending = l.rides.borrow_mut();
                for ride in &cx.rides {
                    if let (Some(vehicle), Some(rider)) =
                        (EntityId::new(ride.vehicle), EntityId::new(ride.rider))
                        && !pending.contains(&(vehicle, rider))
                    {
                        pending.push((vehicle, rider));
                    }
                }
                drop(pending);
                made = MadeBody::of(base.id, std::mem::take(&mut cx.created), &cx.rides);
                for m in &made {
                    l.record_pending(&m.body);
                }
            }
            // TrialSpawner.spawnMob sets persistence after finalization.
            mob.persistent |= r.trial;
            // Shulker.finalizeSpawn faces it south.
            if mob.species() == sunrise_sim::mobs::Species::Shulker {
                base.yaw = 0.0;
                mob.body_yaw = 0.0;
                mob.head_yaw = 0.0;
                let mut old = mob.server_old();
                old.yaw = 0.0;
                old.body_yaw = 0.0;
                old.head_yaw = 0.0;
                mob.set_server_old(old);
            }
        }
        // TrialSpawner.spawnMob sets persistence after finalization, before equipment.
        if r.trial {
            mob.persistent = true;
        }
        // The equipment roll consumes RNG before admission, including for vetoed spawns.
        if let Some(table) = r.equipment {
            self.equip_mob_from_table(lp, base, mob, table, random, sequences);
        }
        // NeoForgeEventHandler.builtinMobSpawnBlocker vetoes admission on spawn_cancelled.
        if decision.veto_admission {
            return None;
        }
        let added = base.id.get();
        if let Some(given) = configured_tags {
            let edited = std::mem::take(&mut mob.extra.spawn_tags);
            if edited != given
                && let Some(Tag::Compound(raw)) = tag
            {
                let key = "Tags".into();
                let original = match raw.remove(&key) {
                    Some(Tag::List(tags)) => tags,
                    _ => Vec::new(),
                };
                // Retained tags keep the original NBT strings and their UTF-16 units.
                let mut saved = FxHashMap::<_, std::collections::VecDeque<_>>::default(); // LOOKUP
                for (name, tag) in given.into_iter().zip(original) {
                    saved.entry(name).or_default().push_back(tag);
                }
                let tags: Vec<_> = edited
                    .into_iter()
                    .map(|name| {
                        saved
                            .get_mut(&name)
                            .and_then(|tags| tags.pop_front())
                            .unwrap_or_else(|| Tag::String(name.as_str().into()))
                    })
                    .collect();
                if !tags.is_empty() {
                    raw.insert(key, Tag::List(tags));
                }
            }
        }
        // Preview and insertion use the same tree and the same admission result.
        match &mut plan {
            Planned::Finalized(new, slot) => {
                l.record_pending(new);
                *slot = made;
            }
            Planned::Loaded(tree, _) => {
                if !l.admit_pending_tree(lp, tree) {
                    return None;
                }
            }
        }
        planned.push(plan);
        Some(SpawnerAdded {
            id: added,
            mob: true,
        })
    }
    /// `EntityType.loadEntityRecursive` of a spawner's data of `id`, a type outside the mob table,
    /// with every member snapped to `position` (`SpawnerLevel::load_spawner_entity`): the tree as
    /// `/summon` stages it, with the passengers that cannot exist in Peaceful pruned. None is the
    /// null entity: a type the world's features leave out, or one `EntityType.create` makes
    /// nothing of (`EntityType.Builder.createNothing`: the player). Sunrise also makes no ender
    /// dragon from a spawner yet (#7306), and keeps no ownerless fishing hook, which vanilla keeps
    /// until its first tick (#7448).
    pub(in crate::game::server_side) fn load_spawner_entity_tree(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: &sunrise_core::nbt::Compound,
        id: &str,
        position: [f64; 3],
    ) -> Option<crate::game::persist::StagedEntityTree> {
        if matches!(id, "minecraft:player" | "minecraft:ender_dragon") {
            return None;
        }
        let mut tag = Tag::Compound(entity.clone());
        // Only structure placement can request deferred vanilla finalization, for any member.
        crate::game::commands::data::strip_finalize_tree(&mut tag);
        // EntityType.loadEntityRecursive: a passenger that cannot exist in Peaceful is null.
        if self.difficulty_id(lp) == 0 {
            self.prune_peaceful_summon_passengers(&mut tag);
        }
        // The placement callback applies to the whole passenger tree.
        super::commands::place_summoned(&mut tag, position);
        self.stage_entity_tree(tag)
    }
    /// `tryAddFreshEntityWithPassengers` of the tree the attempt loaded, its root at the attempt's
    /// yaw and no pitch (`snapTo(.., random.nextFloat() * 360, 0)`): refused when a UUID of the
    /// tree is loaded (`getSelfAndPassengers` against the loaded entities). Accepted, the level
    /// keeps it for [`Self::spawner_entity_attempts`] to add before the next attempt, with
    /// `attempt` as its event ID.
    fn plan_spawner_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        l: &super::natural_spawning::GameLevel,
        r: &SpawnerSpawn,
        attempt: u32,
    ) -> Option<SpawnerAdded> {
        let mut tree = l.take_spawner_entity()?;
        if let Tag::Compound(root) = tree.tag_mut() {
            root.insert(
                "Rotation".into(),
                Tag::List(vec![
                    Tag::Float(r.yaw.to_bits()),
                    Tag::Float(0f32.to_bits()),
                ]),
            );
        }
        if self
            .summon_tree_uuids(tree.tag())
            .into_iter()
            .any(|uuid| self.resolve_who_by_uuid(lp, uuid).is_some())
        {
            return None;
        }
        l.accept_spawner_entity(tree);
        Some(SpawnerAdded {
            id: attempt,
            mob: false,
        })
    }
    pub(super) fn decode_spawner_tree(
        &self,
        entity: &sunrise_core::nbt::Compound,
        position: [f64; 3],
        yaw: f32,
    ) -> Option<SpawnTree> {
        let mut tag = entity.clone();
        tag.insert(
            "Rotation".into(),
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(0f32.to_bits())]),
        );
        let mut tag = Tag::Compound(tag);
        // EntityType.loadEntityRecursive runs the placement callback for every member.
        super::commands::place_summoned(&mut tag, position);
        SpawnTree::decode(self, tag)
    }
    /// What a spawner's tick or a spawn egg did, shown and sent.
    pub(in crate::game::server_side) fn apply_spawner_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        events: Vec<SpawnerEvent>,
        ids: &FxHashMap<EntityId, EntityId>, // LOOKUP
        entities: &[(u32, Target)],
        cart: Option<u32>,
    ) -> Result<()> {
        // An entity outside the mob table a spawner added, by its event ID.
        let entity = |key: u32| entities.iter().find(|(k, _)| *k == key).map(|(_, t)| *t);
        let pos = [key.0, key.1, key.2];
        for event in events {
            match event {
                // A cart has no block to update: `sendBlockUpdated` finds nothing to send.
                SpawnerEvent::BlockUpdated if cart.is_some() => {}
                SpawnerEvent::BlockUpdated => self.spawner_block_updated(lp, key),
                // `broadcastEvent`: `level.broadcastEntityEvent(cart, id)`.
                SpawnerEvent::BlockEvent(id) if cart.is_some() => {
                    let at = pos.map(|c| f64::from(c) + 0.5);
                    self.lan_entity_event(lp, cart.unwrap_or_default() as i32, id as i8, at);
                }
                SpawnerEvent::BlockEvent(id) => {
                    self.lan_block_event(lp, pos, id, 0);
                    // The client copy's onEventTriggered.
                    if let Some(BlockEntity::Spawner(s)) =
                        lp.common.lv.world.block_entities.get_mut(&key)
                    {
                        s.client_event(id);
                    }
                }
                SpawnerEvent::LevelEvent(id) => self.server_level_event_at(lp, id, pos, 0),
                // `gameEvent(entity, ENTITY_PLACE, pos)`: `Context.of` the entity, a mob or not.
                SpawnerEvent::EntityPlace(key, at) if entity(key).is_some() => {
                    let center = at.map(|c| f64::from(c) + 0.5);
                    self.entity_event_by(lp, "minecraft:entity_place", center, entity(key));
                }
                SpawnerEvent::EntityPlace(mob, at) => {
                    let who = EntityId::new(mob)
                        .and_then(|mob| ids.get(&mob))
                        .map(|id| Who::Mob(id.get()));
                    self.post_block_game_event(lp, "minecraft:entity_place", at, who, None);
                }
                SpawnerEvent::SpawnAnim(mob) => {
                    if let Some(id) = EntityId::new(mob).and_then(|mob| ids.get(&mob)) {
                        self.mob_poof(lp, id.get());
                    }
                }
            }
        }
        Ok(())
    }
    /// `sendBlockUpdated`: the clients load the new update tag (the client
    /// copy's delay follows it, its display mob is made again).
    pub(in crate::game::server_side) fn spawner_block_updated(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) {
        lp.common
            .lv
            .world
            .path_type_block_updated(sunrise_core::position::BlockPos::new(key.0, key.1, key.2));
        if let Some(BlockEntity::Spawner(s)) = lp.common.lv.world.block_entities.get_mut(&key) {
            s.client_loaded();
        }
        lp.common.lv.world.log_block_change(key);
        lp.common.lv.world.modified.insert((key.0 >> 4, key.2 >> 4));
    }
    /// `LivingEntity.makePoofParticles` (entity event 20) for a mob.
    pub(in crate::game) fn mob_poof(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let lv = &lp.common.lv;
        let Some(key) = mod_api::EntityId::new(id)
            .and_then(|id| lv.store.by_id(id))
            .and_then(|occupant| occupant.entity_key())
            .filter(|&key| lv.bodies.mobs.contains(key))
        else {
            return;
        };
        let Some(base) = lv.store.base(key) else {
            return;
        };
        let at = base.position();
        self.lan_entity_event(lp, id as i32, 20, [at.x, at.y, at.z]);
    }
    /// `SpawnEggItem.useOn` on a spawner: the egg sets its mob, and an op's
    /// egg its effective entity `data` too.
    /// None when the clicked block has no spawner.
    pub(in crate::game) fn use_spawn_egg_on_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        kind: &str,
        data: Option<&sunrise_core::nbt::Compound>,
    ) -> Option<bool> {
        let key = (pos[0], pos[1], pos[2]);
        let trial = match lp.common.lv.world.block_entities.get(&key) {
            Some(BlockEntity::Spawner(_)) => false,
            Some(BlockEntity::TrialSpawner(_)) => true,
            _ => return None,
        };
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWNER_BLOCKS_WORK)
        {
            self.server_system_message(
                lp,
                sunrise_game_data::text::Text::translate("advMode.notEnabled.spawner", &[]),
            );
            return Some(false);
        }
        if trial {
            // TrialSpawnerBlockEntity.setEntityId and setEntityData:
            // overrideEntityToSpawn, which ends in setState(INACTIVE).
            if let Some(BlockEntity::TrialSpawner(t)) =
                lp.common.lv.world.block_entities.get_mut(&key)
            {
                match data {
                    Some(data) => t.override_entity_data(kind, data),
                    None => t.override_entity(kind),
                }
            }
            let ominous = self.trial_spawner_block(lp, key).is_some_and(|(_, o)| o);
            let _ = self.set_trial_spawner_state(lp, key, TrialState::Inactive, ominous);
        } else {
            let mut scope = match open_level_random(self, lp) {
                Ok(scope) => scope,
                Err(error) => {
                    log::error!("spawn egg left the spawner as it was: {error}");
                    return Some(false);
                }
            };
            let ran = scope.run(|_, lp, loan| {
                let mut events = Vec::new();
                if let Some(BlockEntity::Spawner(s)) =
                    lp.common.lv.world.block_entities.get_mut(&key)
                {
                    match data {
                        Some(data) => s.set_entity_data(kind, data, &mut loan.random, &mut events),
                        None => s.set_entity_id(kind, &mut loan.random, &mut events),
                    }
                }
                events
            });
            let events = match settle_level_random(scope, ran) {
                Ok(events) => events,
                Err(error) => {
                    log::error!("spawn egg could not settle the level random: {error}");
                    return Some(false);
                }
            };
            let _ = self.apply_spawner_events(lp, key, events, &FxHashMap::default(), &[], None); // LOOKUP
        }
        // sendBlockUpdated(3) and the player's block_change game event.
        self.spawner_block_updated(lp, key);
        self.post_block_game_event(lp, "minecraft:block_change", pos, Some(Who::Player), None);
        Some(true)
    }
    /// `EntityType.createDefaultStackConfig` on an entity an item made (a
    /// vehicle, a hanging entity, an armor stand): the item's custom name and
    /// custom data (`applyComponentsFromItemStack`:
    /// `Entity.applyImplicitComponent`'s two, saved as `CustomName` and
    /// `data`), then its `minecraft:entity_data` merged over the entity's own
    /// compound and loaded (`updateCustomEntityTag`) when it names this type.
    /// An op-only type (command block and spawner minecarts) takes it from an
    /// op player only, never from a dispenser (`by_player` false).
    pub(in crate::game) fn apply_item_stack_config(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: super::commands::Target,
        kind: &str,
        stack: &sunrise_items::items::ItemStack,
        by_player: bool,
    ) {
        let op = by_player && self.acting_player_is_op(lp);
        let configures = stack
            .data()
            .is_some_and(|d| d.custom_name.is_some() || d.other("minecraft:custom_data").is_some())
            || sunrise_sim::block_entity_item::spawn_egg_entity_data(stack, kind, op).is_some();
        if !configures {
            return;
        }
        let Some(own) = self.command_target_nbt(lp, target) else {
            return;
        };
        let tag = sunrise_sim::block_entity_item::stack_configured_entity_by(stack, kind, &own, op);
        // The entity's own compound, its name and data merged in: it loads back.
        let _ = self.apply_entity_nbt(lp, target, tag);
    }
}
