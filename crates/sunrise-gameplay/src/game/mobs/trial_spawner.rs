//! Trial spawners in the game: `TrialSpawner.tickServer` for every trial
//! spawner (`mobs::trial_spawner`), the block's state as it changes, the mobs
//! it adds and the rewards it ejects.
use super::{
    natural_spawning::GameLevel,
    spawner::{Planned, open_level_random, settle_level_random},
};
use crate::game::ServerGame;
use crate::game::loot_facts::loot_operands_with;
use crate::game::server_side::ServerTurn;
use mod_api::EntityId;
use sunrise_core::nbt::Tag;
use sunrise_core::{
    fast_hash::FxHashMap,
    geometry::Vec3,
    identifier::Identifier,
    random::{LegacyRandom, LevelRandom, RandomSource, SeededLootRandom},
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::commands_common::{
    CommandsCommonGameExt2 as _, Target, entity_key_of,
};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_items::random_sequences::RandomSequences;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::mobs::{
    Who,
    spawner::SpawnerSpawn,
    trial_spawner::{
        TRIAL_OMEN_TICKS_PER_LEVEL, TrialEvent, TrialPlayer, TrialSpawner, TrialSpawnerExt,
        TrialSpawnerLevel, TrialState, Uuid,
    },
};
use sunrise_sim::store::{
    base::{EntityBase, uuid_to_u128},
    key::EntityKey,
};
use sunrise_world::loot::{
    access::{LootFacts, LootOps, LootStreams, ParamSet},
    eval,
    roll_random::RollRandom,
};

type Pos = (i32, i32, i32);

impl TrialSpawnerLevel for GameLevel<'_, '_> {
    fn game_time(&self) -> i64 {
        self.game.level_data.game_time
    }
    fn mob_spawning(&self) -> bool {
        self.game
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
    }
    fn players(&self) -> Vec<TrialPlayer> {
        let guests = self
            .game
            .lan_present(self.lp)
            .into_iter()
            .map(|g| TrialPlayer {
                uuid: g.uuid,
                block: g.position.map(|v| v.floor() as i32),
                eye: g.eye,
                creative: g.creative,
                spectator: g.spectator,
                position: g.position,
                height: g.height,
                alive: g.alive,
                omen: g.omen,
            });
        let (Some(p), Some(view)) = (
            self.lp.common.pl.player.as_ref(),
            self.game.player_view(self.lp),
        ) else {
            return guests.collect();
        };
        let host = TrialPlayer {
            uuid: self.game.acting_uuid(self.lp),
            block: [p.position.x, p.position.y, p.position.z].map(|v| v.floor() as i32),
            eye: view.eye,
            creative: self.lp.common.pl.creative,
            spectator: self.game.spectator(&self.lp.common),
            position: [p.position.x, p.position.y, p.position.z],
            height: p.dimensions.height,
            alive: self.game.level.health > 0.0,
            omen: super::lan_mobs::omen_of(&self.lp.common.pl.potion_effects),
        };
        std::iter::once(host).chain(guests).collect()
    }
    fn visual_hit(&self, from: [f64; 3], to: [f64; 3]) -> Option<[i32; 3]> {
        let v = |p: [f64; 3]| Vec3::new(p[0], p[1], p[2]);
        self.w.visual_hit(v(from), v(to))
    }
    fn entity_block(&self, uuid: Uuid) -> Option<[i32; 3]> {
        if let Some((_, base)) = self.live_mob(uuid) {
            let at = base.position();
            return Some([at.x, at.y, at.z].map(|v| v.floor() as i32));
        }
        // Any other entity of the level (`ServerLevel.getEntity`): alive while it is in place.
        let t = trial_entity_target(self.game, self.lp, uuid)?;
        Some(
            self.game
                .target_position(self.lp, t)?
                .map(|v| v.floor() as i32),
        )
    }
    fn entity_box(&self, uuid: Uuid) -> Option<([f64; 3], f32)> {
        let Some((key, base)) = self.live_mob(uuid) else {
            let t = trial_entity_target(self.game, self.lp, uuid)?;
            let kind = self.game.target_type(self.lp, t);
            let b = self.game.spawner_count_box(self.lp, t, &kind)?;
            return Some((
                self.game.target_position(self.lp, t)?,
                (b.max_position().y - b.min_position().y) as f32,
            ));
        };
        let at = base.position();
        let b = self.lp.common.lv.store.bounds(key)?;
        Some((
            [at.x, at.y, at.z],
            (b.max_position().y - b.min_position().y) as f32,
        ))
    }
    fn no_block_collision(&self, block: [i32; 3]) -> bool {
        self.w
            .block_collision_boxes(block[0], block[1], block[2])
            .is_empty()
    }
    fn loot_items(&self, table: &str, seed: i64) -> Vec<ItemStack> {
        roll_reward(
            self.game,
            self.lp,
            &mut RandomSequences::default(),
            table,
            &mut SeededLootRandom::for_loot(LegacyRandom::new(seed)),
            false,
        )
    }
    fn seed(&self) -> i64 {
        self.game.level.seed
    }
}

impl GameLevel<'_, '_> {
    /// A living, not yet removed mob by uuid: its key and base.
    fn live_mob(&self, uuid: Uuid) -> Option<(EntityKey, &EntityBase)> {
        let lv = &self.lp.common.lv;
        let key = lv.store.by_uuid(uuid_to_u128(uuid))?.entity_key()?;
        let mob = sunrise_sim::mobs::mob_read(&lv.bodies.mobs, &lv.store, key)?;
        (!mob.base.is_removed() && mob.synced.alive()).then_some((key, mob.base))
    }
}

/// `LootTable.getRandomItems` over an empty context: on `random` as given, or the table's own sequence when `by_sequence`, else on `random`.
fn roll_reward(
    game: &ServerGame<'_>,
    lp: &ServerTurn,
    sequences: &mut RandomSequences,
    table: &str,
    random: &mut dyn RollRandom,
    by_sequence: bool,
) -> Vec<ItemStack> {
    let ServerGame { common, server } = game;
    let Some(tables) = server.world_tables.0.as_ref() else {
        return Vec::new();
    };
    let items = match &common.server_items {
        Some(items) => items,
        None => &tables.items,
    };
    let generation = items.loot_generation();
    let Some(id) = Identifier::parse(table)
        .ok()
        .and_then(|id| generation.table_id(&id))
    else {
        log::error!("trial spawner loot table {table} is not loaded");
        return Vec::new();
    };
    let mut operands = loot_operands_with(common, tables, items, sequences, lp);
    let (reads, mut pool, mut effects, caps) = operands.split();
    let streams = if by_sequence {
        LootStreams::Level {
            level: random,
            sequences: &mut pool,
        }
    } else {
        LootStreams::Given(random)
    };
    let facts = LootFacts {
        set: ParamSet::default(),
        origin: None,
        this: None,
        interacting: None,
        attacker: None,
        direct_attacker: None,
        last_damage_player: None,
        damage: None,
        tool: None,
        explosion_radius: None,
        block: None,
        enchantment_level: None,
        luck: 0.0,
        target: None,
        tool_extra: None,
        enchantment_active: None,
        container: None,
    };
    let rolled = eval::roll_root(
        generation,
        id,
        streams,
        LootOps {
            facts: &facts,
            reads: &reads,
            items: &caps,
            dynamic: None,
            effects: &mut effects,
        },
    );
    match rolled {
        Ok(rolled) => rolled.stacks,
        Err(error) => {
            log::error!("trial spawner loot table {table}: {error}");
            Vec::new()
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The server tick of the trial spawner at `key`. Its client tick comes
    /// after every block entity's.
    pub(in crate::game) fn tick_trial_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Result<()> {
        let Some((current, ominous)) = self.trial_spawner_block(lp, key) else {
            return Ok(());
        };
        let Some((lease, BlockEntity::TrialSpawner(mut spawner))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return Ok(());
        };
        let result = self.server_tick_trial_spawner(lp, key, &mut spawner, current, ominous);
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::TrialSpawner(spawner));
        result
    }
    /// What the LAN encoder builds update tags from beyond the block entity:
    /// the mods' hook (`api_block_entity_update_tag`), and the block
    /// states with `trial_spawner_state=active`, the only ones whose tag
    /// holds `next_mob_spawns_at` (`TrialSpawnerStateData.getUpdateTag`).
    pub(in crate::game::server_side) fn lan_update_tag_sources(
        &self,
        encoder: &mut sunrise_sim::lan::chunks::ChunkEncoder,
    ) {
        encoder.mod_update_tag = Some(|pos, entity| {
            let mut tag = None;
            crate::game::ServerGame::api_block_entity_update_tag(pos, entity, &mut tag);
            tag
        });
        let registry = self.common.pack.assets.registry;
        encoder.trial_active = (0..registry.len() as u32)
            .filter(|&i| {
                registry
                    .state(sunrise_world::registry::BlockStateId(i))
                    .is_some_and(|b| {
                        b.name == "minecraft:trial_spawner"
                            && b.properties
                                .get("trial_spawner_state")
                                .is_some_and(|s| s == TrialState::Active.name())
                    })
            })
            .collect();
    }
    /// The trial spawner block at `key`: its state and ominous flag.
    pub(in crate::game) fn trial_spawner_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Option<(TrialState, bool)> {
        let block = self
            .common
            .pack
            .assets
            .registry
            .state(lp.common.lv.world.block(key.0, key.1, key.2))?;
        if sunrise_game_data::block_entity_types::factory_block(&block.name)
            != "minecraft:trial_spawner"
        {
            return None;
        }
        let state = block
            .properties
            .get("trial_spawner_state")
            .and_then(|s| TrialState::from_name(s))
            .unwrap_or_default();
        Some((
            state,
            block.properties.get("ominous").is_some_and(|v| v == "true"),
        ))
    }
    pub fn server_tick_trial_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        spawner: &mut TrialSpawner,
        current: TrialState,
        ominous: bool,
    ) -> Result<()> {
        let pos = [key.0, key.1, key.2];
        let source = Some(mod_api::Spawner::Trial {
            pos: mod_api::BlockPos::new(key.0, key.1, key.2),
        });
        let mut scope = open_level_random(self, lp)?;
        let ran = scope.run(|game, lp, loan| {
            let lp = &*lp;
            let random = &mut loan.random;
            let sequences =
                std::cell::RefCell::new(std::mem::take(&mut game.server.rand_sequences));
            let mut events = Vec::new();
            let mut planned: Vec<Planned> = Vec::new();
            let mut uuids: Vec<(u32, Uuid)> = Vec::new();
            // The entities outside the mob table it spawned, added after the tick as the mobs are.
            let mut entities: Vec<(Uuid, crate::game::persist::StagedEntityTree)> = Vec::new();
            let mut ejected: Vec<(ItemStack, [f64; 3])> = Vec::new();
            let (next, rides) = {
                let game = &*game;
                let view = crate::game::server_side::ServerAtRef { g: game, lp };
                view.with_natural_level(|level| {
                    let mut spawn = |l: &GameLevel, rng: &mut LevelRandom, r: &SpawnerSpawn| {
                        if l.game.common.res.mob_types().get(r.id).is_none() {
                            let (uuid, tree) = l.game.trial_spawner_entity(lp, r, rng)?;
                            entities.push((uuid, tree));
                            return Some(uuid);
                        }
                        let mut sequences = sequences.borrow_mut();
                        let added = l.game.plan_spawner_mob(
                            lp,
                            l,
                            r,
                            source,
                            &mut planned,
                            rng,
                            &mut sequences,
                        )?;
                        let uuid = match planned.last()? {
                            Planned::Loaded(tree, _) => tree.root_uuid(),
                            Planned::Finalized(new, _) => new.base.uuid,
                        };
                        uuids.push((added.id, uuid));
                        Some(uuid)
                    };
                    // TrialSpawner.ejectReward: throw loot items out (accuracy 2).
                    let mut eject = |table: &str, random: &mut LevelRandom| {
                        let drops =
                            roll_reward(game, lp, &mut sequences.borrow_mut(), table, random, true);
                        let any = !drops.is_empty();
                        for stack in drops {
                            // The power, which only scales the direction's x and z (0 going up).
                            sunrise_core::random::RandomSource::next_double(random);
                            let spread = 0.017_227_5 * 2.0;
                            let v = [
                                random.triangle(0.0, spread),
                                random.triangle(0.2, spread),
                                random.triangle(0.0, spread),
                            ];
                            ejected.push((stack, v));
                        }
                        any
                    };
                    let state = spawner.server_tick(
                        level,
                        random,
                        pos,
                        current,
                        ominous,
                        &mut spawn,
                        &mut eject,
                        &mut events,
                    );
                    (state, std::mem::take(&mut *level.rides.borrow_mut()))
                })
            };
            game.server.rand_sequences = sequences.into_inner();
            (next, rides, planned, uuids, entities, ejected, events)
        });
        let (next, rides, planned, uuids, entities, ejected, events) =
            settle_level_random(scope, ran)?;
        let ids = self.add_planned(lp, planned, rides);
        let mut by_uuid = FxHashMap::default(); // LOOKUP
        for (provisional, uuid) in uuids {
            if let Some(id) = EntityId::new(provisional).and_then(|key| ids.get(&key)) {
                by_uuid.insert(uuid, *id);
            }
        }
        let mut placed: FxHashMap<Uuid, Target> = FxHashMap::default(); // LOOKUP
        for (uuid, tree) in entities {
            if let Some(t) =
                self.spawn_staged_entity_from(lp, tree, crate::game::persist::FreshTree::Spawner)
            {
                placed.insert(uuid, t);
            }
        }
        let center = pos.map(|v| f64::from(v) + 0.5);
        // Vec3.atBottomCenterOf(pos).relative(UP, 1.2), lowered by spawnItem.
        let above = [center[0], center[1] + 0.7 - 0.125, center[2]];
        for (stack, v) in ejected {
            self.spawn_item_thrown(lp, stack, above, v);
        }
        if next != current || ominous != spawner.is_ominous {
            self.set_trial_spawner_state(lp, key, next, spawner.is_ominous)?;
        }
        for event in events {
            match event {
                TrialEvent::BlockUpdated => self.mark_block_entity_updated(lp, key),
                TrialEvent::LevelEvent(id, at, data) => {
                    self.server_level_event_at(lp, id, at, data)
                }
                TrialEvent::Sound(name) => {
                    self.server_play_sound(&format!("minecraft:{name}"), center, 1.0, 1.0)
                }
                // Written with the state above.
                TrialEvent::OminousSet(_) => {}
                // `gameEvent(entity, ENTITY_PLACE, pos)`: `Context.of` the entity, a mob or not.
                TrialEvent::EntityPlace(uuid, at) if placed.contains_key(&uuid) => {
                    let center = at.map(|c| f64::from(c) + 0.5);
                    let source = placed.get(&uuid).copied();
                    self.entity_event_by(lp, "minecraft:entity_place", center, source);
                }
                TrialEvent::EntityPlace(uuid, at) => {
                    let who = by_uuid.get(&uuid).map(|id| Who::Mob(id.get()));
                    self.post_block_game_event(lp, "minecraft:entity_place", at, who, None);
                }
                TrialEvent::TrialOmen(uuid) => self.bad_omen_to_trial_omen(lp, uuid),
                TrialEvent::Discard(uuid) => {
                    let lv = &mut lp.common.lv;
                    let found = lv
                        .store
                        .by_uuid(uuid_to_u128(uuid))
                        .and_then(|occupant| occupant.entity_key())
                        .and_then(|key| {
                            let base = lv.store.base(key)?;
                            (!base.is_removed()).then(|| (key, base.id.get(), base.position()))
                        });
                    if let Some((key, id, at)) = found
                        && let Some(m) = lv.bodies.mobs.get_mut(key)
                    {
                        let drops = sunrise_sim::mobs::drops::drop_preserved_equipment(m);
                        for stack in drops {
                            self.spawn_at_location(lp, at, 0.0, stack);
                        }
                        self.remove_mob_now(lp, id, false);
                    } else if let Some(t) = trial_entity_target(self, lp, uuid)
                        && let Some(id) =
                            sunrise_gameplay_common::game::commands_common::target_id(t)
                        && let Some(entity) = self.entity(lp, id)
                    {
                        // `entity.remove(DISCARDED)` of an entity that is no mob.
                        self.entity_discard(lp, entity);
                    }
                }
                TrialEvent::SoundAt(name, at, pitch) => self.server_play_sound(
                    &format!("minecraft:{name}"),
                    at.map(|v| f64::from(v) + 0.5),
                    1.0,
                    pitch,
                ),
                TrialEvent::ItemSpawner {
                    item,
                    position,
                    delay,
                } => self.add_ominous_item_spawner(lp, item, position, delay),
            }
        }
        Ok(())
    }
    /// `setState` (and `removeOminous`): the block's state and ominous flag.
    pub(in crate::game::server_side) fn set_trial_spawner_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        state: TrialState,
        ominous: bool,
    ) -> Result<()> {
        let current = lp.common.lv.world.block(key.0, key.1, key.2);
        let Some(mut block) = self.common.pack.assets.registry.state(current).cloned() else {
            return Ok(());
        };
        block
            .properties
            .insert("trial_spawner_state".into(), state.name().into());
        block
            .properties
            .insert("ominous".into(), ominous.to_string());
        let id = self.common.pack.assets.registry.resolve(&block)?;
        self.level_set(lp, [key.0, key.1, key.2], id)
    }
    /// `transformBadOmenIntoTrialOmen`: Bad Omen becomes Trial Omen, 15
    /// minutes per level, with Trial Omen's sound when it is new. `uuid` is
    /// the player found: the one in the game's frame, else a guest.
    fn bad_omen_to_trial_omen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: Uuid,
    ) {
        if self.acting_uuid(lp) == uuid {
            self.transform_player_bad_omen(lp);
            return;
        }
        let acting = self.server.players.actor_conn();
        let conn = self.server.lan.as_ref().and_then(|host| {
            host.hub.guests.iter().find_map(|g| {
                (sunrise_sim::lan::playerdata::uuid_ints(g.uuid) == uuid && Some(g.conn) != acting)
                    .then_some(g.conn)
            })
        });
        if let Some(conn) = conn {
            self.as_player(lp, conn, |g, lp| g.transform_player_bad_omen(lp));
        }
    }
    /// `TrialSpawnerStateData.transformBadOmenIntoTrialOmen` for the acting
    /// player: `removeEffect(BAD_OMEN)` then `addEffect(TRIAL_OMEN)` through
    /// the standard effect hooks and added-sound path.
    fn transform_player_bad_omen(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(amplifier) = lp.common.pl.potion_effects.amplifier("bad_omen") else {
            return;
        };
        if let Some(def) = sunrise_game_data::potions::effect("bad_omen") {
            self.remove_player_effects(lp, Some(def.index));
        }
        self.add_player_effect(
            lp,
            sunrise_level::effects::EffectInstance::new(
                "trial_omen",
                TRIAL_OMEN_TICKS_PER_LEVEL * (amplifier + 1),
                0,
            ),
        );
    }
    /// `sendBlockUpdated` of a block entity: the clients load its new update tag.
    pub fn mark_block_entity_updated(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) {
        lp.common
            .lv
            .world
            .path_type_block_updated(sunrise_core::position::BlockPos::new(key.0, key.1, key.2));
        lp.common.lv.world.log_block_change(key);
        lp.common.lv.world.modified.insert((key.0 >> 4, key.2 >> 4));
    }
}

/// Swap Bad Omen for Trial Omen on `effects`; true when Trial Omen is new.
#[cfg(test)]
fn transform_bad_omen(effects: &mut sunrise_level::effects::PlayerEffects) -> bool {
    let Some(amplifier) = effects.amplifier("bad_omen") else {
        return false;
    };
    effects.list.retain(|e| e.id != "bad_omen");
    let new = effects.get("trial_omen").is_none();
    effects.add(sunrise_level::effects::EffectInstance::new(
        "trial_omen",
        TRIAL_OMEN_TICKS_PER_LEVEL * (amplifier + 1),
        0,
    ));
    new
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

/// Any entity other than a mob or a player a trial spawner tracks by `uuid` (`ServerLevel.getEntity`), while it is alive.
fn trial_entity_target(game: &ServerGame<'_>, lp: &ServerTurn, uuid: Uuid) -> Option<Target> {
    let lv = &lp.common.lv;
    game.target_with_uuid(lp, uuid).filter(|t| match *t {
        Target::Mob(_) | Target::Player | Target::Guest(_) => false,
        Target::Stand(id) => entity_key_of(&lv.store, id)
            .and_then(|key| lv.bodies.armor_stands.get(key))
            .is_some_and(|stand| stand.health > 0.0),
        Target::Dragon(id) => entity_key_of(&lv.store, id)
            .and_then(|key| lv.bodies.dragons.get(key))
            .is_some_and(|dragon| dragon.health > 0.0),
        _ => true,
    })
}

fn snap_tree_yaw(tag: &mut Tag, rng: &mut LevelRandom) {
    let Tag::Compound(map) = tag else {
        return;
    };
    let yaw = RandomSource::next_float(rng) * 360.0;
    map.insert(
        "Rotation".into(),
        Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(0f32.to_bits())]),
    );
    if let Some(Tag::List(passengers)) = map.get_mut(&"Passengers".into()) {
        for passenger in passengers {
            snap_tree_yaw(passenger, rng);
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The tree of a trial spawner's entity outside the mob table with the UUID it will have; None when it cannot exist or a UUID of its tree is loaded.
    fn trial_spawner_entity(
        &self,
        lp: &ServerTurn,
        r: &SpawnerSpawn,
        rng: &mut LevelRandom,
    ) -> Option<(Uuid, crate::game::persist::StagedEntityTree)> {
        let mut tree = self.load_spawner_entity_tree(lp, r.entity, r.id, r.position)?;
        let uuid = sunrise_sim::entity_nbt::entity_uuid(tree.tag())
            .unwrap_or_else(sunrise_sim::save::random_uuid);
        snap_tree_yaw(tree.tag_mut(), rng);
        if let Tag::Compound(root) = tree.tag_mut() {
            root.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        if self
            .summon_tree_uuids(tree.tag())
            .into_iter()
            .any(|uuid| lp.common.lv.store.by_uuid(uuid_to_u128(uuid)).is_some())
        {
            return None;
        }
        Some((uuid, tree))
    }
}

#[cfg(test)]
mod omen_tests {
    use super::*;
    use sunrise_level::effects::{EffectInstance, PlayerEffects};
    use sunrise_sim::mobs::trial_spawner::Omen;

    #[test]
    fn bad_omen_becomes_trial_omen_per_level() {
        let omen_of = super::super::lan_mobs::omen_of;
        let mut e = PlayerEffects::default();
        assert_eq!(omen_of(&e), None);
        e.add(EffectInstance::new("bad_omen", 100, 1));
        assert_eq!(omen_of(&e), Some(Omen::Bad));
        assert!(transform_bad_omen(&mut e));
        assert!(e.get("bad_omen").is_none());
        assert_eq!(
            e.get("trial_omen").unwrap().duration,
            TRIAL_OMEN_TICKS_PER_LEVEL * 2
        );
        assert_eq!(omen_of(&e), Some(Omen::Trial));
        assert!(!transform_bad_omen(&mut e));
    }
}
