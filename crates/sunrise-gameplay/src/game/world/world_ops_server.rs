//! Server-side implementations of `side_ops::world` and server-only world/save/control helpers.
#[path = "world_ops_server/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use super::*;
use crate::game::lan_crafting::NO_RECORD;
use crate::game::native_hooks::fire;
use crate::game::server_side::players::ServerPlayers;
use mod_api::EntityId;
use serde_json::{Value, json};
use sunrise_gameplay_common::game::native_surface::{ActorAttachments, SideMeta};
use sunrise_gameplay_common::game::transactions::LevelKey;
use sunrise_sim::lan::PlayerBodies as _;

/// The acting player's body incarnation from disjoint `players` and `levels` borrows, usable while the installed player is mutably borrowed.
pub(in crate::game) fn acting_player_incarnation(
    players: &crate::game::server_side::players::Players,
    levels: &crate::game::server_side::levels::Levels,
) -> Option<mod_api::Incarnation> {
    let key = players
        .actor()
        .unwrap_or(sunrise_sim::lan::PlayerKey::CONSOLE);
    let guard = levels
        .player_homes()
        .home(key)
        .map(|home| home.body.guard)
        .or_else(|| {
            let id = EntityId::new(players.actor_entity()?)?;
            let level = levels.directory().route(id)?;
            let (common, _) = levels.parked_level_by_instance(level)?;
            match common.store.resolve_in(level, id)? {
                sunrise_sim::store::owner::ServerTarget::Entity(entry) => {
                    Some(entry.occupant.player()?.guard)
                }
                sunrise_sim::store::owner::ServerTarget::Part(_) => None,
            }
        })?;
    mod_api::Incarnation::new(guard.get())
}

impl crate::game::ServerGame<'_> {
    #[inline(always)]
    pub fn server_game_side_meta<'a>(
        &'a self,
        common: &sunrise_gameplay_common::game::CommonTurn,
    ) -> SideMeta<'a> {
        let level = self.common.native_lifecycle.epoch().and_then(|epoch| {
            let key = common.lv.dim().key();
            let id = mod_api::__private::dimension_id(key)?;
            Some(mod_api::LevelRef::with_generation(
                epoch,
                key,
                self.server.levels.0.runtime.generation_of(id),
            ))
        });
        SideMeta {
            player_uuid: self.server.players.actor_uuid(),
            player_incarnation: acting_player_incarnation(
                &self.server.players,
                &self.server.levels.0,
            ),
            level,
            session_lock: self.server.session.0.locked(),
            actor_attachments: ActorAttachments(
                self.server
                    .players
                    .installed_header()
                    .map(|header| &header.attachments),
            ),
        }
    }

    pub(in crate::game) fn server_with_level_access<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        placement_preview: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.with_level_access(lp, placement_preview, f)
    }

    pub(in crate::game) fn server_after_with_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.flush_spill(lp);
        if self.server.lan.is_some() {
            self.flush_lan_particles(lp);
            self.flush_native_sounds(lp);
        }
    }

    pub(in crate::game) fn server_update_chunk_tickets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.rebuild_chunk_tickets(lp, true);
    }

    pub(in crate::game) fn server_section_mesh_pending_in(
        &self,
        _section: (i32, i32, i32),
    ) -> bool {
        false
    }

    pub(in crate::game) fn server_landing_change_cancelled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: Option<u128>,
        position: BlockPos,
        from: BlockStateId,
        to: BlockStateId,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::EntityChangeBlockPre) {
            return false;
        }
        let mut cancel = false;
        self.native_entity_change_block_pre(
            lp,
            fire::EntityChangeBlockPreCall {
                player,
                entity: None,
                kind: "minecraft:player",
                pos: [position.x, position.y, position.z],
                from,
                to,
                cancel: &mut cancel,
            },
        );
        cancel
    }

    pub(in crate::game) fn server_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if !self.common.is_logical_server() {
            return Err("client-role game cannot tick a server level".into());
        }
        if self.server.hold_server {
            return Ok(());
        }
        self.abort_open_transactions(lp);
        self.common.update_interaction_ranges(&mut lp.common);
        let running = self.common.clock.world_runs();
        if running {
            sunrise_level::spans::time("tick_functions", || self.tick_functions(lp));
        }
        self.tick_first_level(lp, running)
    }

    pub(in crate::game) fn server_drop_stack_from_eyes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        if stack.count == 0 {
            return None;
        }
        self.swing_hand(lp, Hand::Main, SwingAnimation::DEFAULT);
        let eye = self.common.eye_position(&lp.common)?;
        self.throw_from_eyes(lp, stack, eye, false, thrown_from_hand)
    }

    pub(in crate::game) fn server_give_experience_points(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        points: i32,
    ) {
        let Some(points) = self.xp_change(lp, points) else {
            return;
        };
        lp.common.pl.player_score = lp.common.pl.player_score.wrapping_add(points);
        let old_level = lp.common.pl.experience.level;
        lp.common.pl.experience.add_points(points);
        while lp.common.pl.experience.progress < 0.0 {
            let xp = &lp.common.pl.experience;
            let lost = xp.progress * sunrise_sim::entities::Experience::needed(xp.level) as f32;
            let had_level = xp.level > 0;
            self.add_experience_levels(lp, -1);
            let xp = &mut lp.common.pl.experience;
            xp.progress = if had_level {
                1.0 + lost / sunrise_sim::entities::Experience::needed(xp.level) as f32
            } else {
                0.0
            };
        }
        while lp.common.pl.experience.progress >= 1.0 {
            let xp = &mut lp.common.pl.experience;
            xp.progress =
                (xp.progress - 1.0) * sunrise_sim::entities::Experience::needed(xp.level) as f32;
            self.add_experience_levels(lp, 1);
            let xp = &mut lp.common.pl.experience;
            xp.progress /= sunrise_sim::entities::Experience::needed(xp.level) as f32;
        }
        self.native_player_level_changed(lp, old_level);
    }

    pub(in crate::game) fn server_journal_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
        if self.common.transactions.frames.is_empty() {
            return;
        }
        let key = LevelKey::of(&lp.common.lv);
        let Some(kept) = crate::game::entity_server::raw_entity_slots_mut(
            &mut lp.common.lv,
            id,
            None,
            |slots, loot| sunrise_gameplay_common::game::transactions::KeptEntitySlots {
                slots: slots.clone(),
                loot: loot.clone(),
            },
        ) else {
            return;
        };
        if let Some(journal) = self.common.transactions.level_mut(key) {
            journal.entities.entry(id).or_insert(kept);
        }
    }

    pub(in crate::game) fn server_active_level_ref(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        epoch: mod_api::WorldEpoch,
    ) -> Option<mod_api::LevelRef> {
        Some(self.level_ref(epoch, lp.common.lv.dim().key()))
    }

    pub(in crate::game) fn server_recipes(&self) -> &Recipes {
        match &self.server.world_tables.0 {
            Some(tables) => &tables.recipes,
            None => self
                .synced_recipes()
                .unwrap_or_else(|| self.common.res.recipes()),
        }
    }

    /// The block entity at `pos` saved with its id and position
    /// (`saveWithFullMetadata`), or the saved one Sunrise keeps as loaded:
    /// what a broken block's loot sees as `LootContextParams.BLOCK_ENTITY`.
    pub(in crate::game) fn loot_block_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        block: &str,
    ) -> Option<sunrise_core::nbt::Tag> {
        let key = (pos[0], pos[1], pos[2]);
        match lp.common.lv.world.block_entities.get(&key) {
            Some(entity) => {
                let items = self.common.res.items();
                let current = self.encode_live_block_entity(lp, key, entity, block, items);
                Some(
                    sunrise_gameplay_common::game::spill_common::live_full_metadata(
                        &lp.common.lv.world,
                        key,
                        entity,
                        block,
                        items,
                        current,
                    ),
                )
            }
            None => {
                sunrise_gameplay_common::game::spill_common::saved_entity(&lp.common.lv.world, pos)
            }
        }
    }

    /// `Block.getDrops` for a block a player breaks, rolled from its table's sequence else the level random, with `pending` retaining its block entity.
    pub(in crate::game) fn block_loot_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        held: Option<&ItemStack>,
    ) -> Vec<ItemStack> {
        let dynamic = self.common.pending.dynamic(pos);
        let (_, entity) = self.native_clicker(lp);
        let roll = sunrise_items::items::BlockLootRoll {
            held,
            dynamic: &dynamic,
            breaker: true,
            ..Default::default()
        };
        let mut drops = self.roll_block_loot(lp, pos, state, Some(entity as u32), roll);
        let player = self.native_acting_id(lp);
        self.native_block_loot(lp, pos, state, Some(player), held, None, &mut drops);
        drops
    }

    /// `Player.drop`: the statistics and a thrown item entity in front of the player.
    pub(in crate::game) fn player_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        thrown: ItemStack,
    ) -> Option<u32> {
        let eye = self.common.eye_position(&lp.common)?;
        // LivingEntity.drop: every drop swings the main hand, a menu's
        // THROW and a creative tab's drop included.
        self.swing_hand(lp, Hand::Main, SwingAnimation::DEFAULT);
        // ServerPlayer.drop: the drop statistics, only when an item entity came of it.
        let (item, count) = (thrown.item.clone(), thrown.count as i32);
        let dropped = self.throw_from_eyes(lp, thrown, eye, false, true)?;
        self.side_award_stat(lp, "dropped", &item, count);
        self.side_award_custom_stat(lp, "drop", 1);
        Some(dropped)
    }

    /// `Player.attack`'s `isSweepAttack`, decided before the hit as vanilla does
    /// (`crit`: the hit on a living target is critical): where the sweep plays,
    /// none without one. Reads the charge, so before the hit resets it.
    pub(in crate::game) fn sweep_before_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: &str,
        crit: bool,
    ) -> Option<[f64; 3]> {
        let scale = self.attack_strength_scale(lp);
        self.sweep_attack_position(lp, scale, crit, target)
    }

    /// `Player.attack`'s sounds when a vehicle takes the hit (it always does, and
    /// can't be hit critically): knockback when sprinting at full strength, then
    /// strong or weak, or the `sweep` decided before the hit around the vehicle's
    /// box `area`. Before the hit resets the charge (`Player.onAttack`).
    pub(in crate::game) fn vehicle_attack_sounds(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        area: Aabb,
        sweep: Option<[f64; 3]>,
        magic: Option<i32>,
    ) {
        self.attack_effects(lp, area, sweep, None, false, mace::Spared::Nothing, magic);
    }

    /// A mob explosion (`ServerLevel.explode` with `ExplosionInteraction.MOB`:
    /// blocks are kept without mobGriefing, else the mob_explosion_drop_decay
    /// rule picks decay). Mods are asked through `can_entity_grief` for
    /// `source`, the exploding entity (the rule alone without one).
    pub(in crate::game) fn explode_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: Option<u32>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        blast: explosion::ExplosionSource,
    ) -> Result<()> {
        let interaction = if !self.can_entity_grief(lp, source) {
            explosion::BlockInteraction::Keep
        } else {
            self.destroy_type(sunrise_game_data::gamerules::vanilla::MOB_EXPLOSION_DROP_DECAY)
        };
        self.server_explode_from(lp, center, radius, interaction, fire, blast)
    }

    /// Copies of a save batch carrying its live block entities and save data.
    pub fn with_entities<'a>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        chunks: impl IntoIterator<Item = &'a Arc<sunrise_level::chunk::Chunk>>,
    ) -> Vec<Arc<sunrise_level::chunk::Chunk>> {
        sunrise_sim::save::chunks_with_block_entities(
            chunks,
            &lp.common.lv.world.block_entities,
            &lp.common.lv.world.block_names,
        )
        .into_iter()
        .map(|mut c| {
            self.attach_save_data(lp, &mut c);
            if mod_api::__private::has_part_hook(mod_api::HookId::BlockEntitySaveAdditional) {
                let edits: std::collections::BTreeMap<_, _> = c // LOOKUP: keyed by block pos, field type is BTreeMap in sunrise-sim
                    .block_entities
                    .iter()
                    .filter_map(|(pos, entity)| {
                        let BlockEntity::Mod(entity) = entity else {
                            return None;
                        };
                        if !matches!(
                            lp.common.lv.world.block_entities.get(pos),
                            Some(BlockEntity::Mod(_))
                        ) {
                            return None;
                        }
                        let registry = self.common.pack.assets.registry;
                        let block = registry
                            .state(c.block(pos.0 & 15, pos.1, pos.2 & 15))
                            .map_or("", |state| state.name.as_str());
                        self.capture_block_entity_payload(
                            lp,
                            *pos,
                            block,
                            entity,
                            self.common.res.items(),
                        )
                        .map(|edited| (*pos, edited))
                    })
                    .collect();
                if !edits.is_empty() {
                    Arc::make_mut(c.saved.get_or_insert_with(Default::default))
                        .block_entity_save_edits = Some(Arc::new(edits));
                }
            }
            Arc::new(c)
        })
        .collect()
    }

    /// `BlockTransformer.transformBlock`'s `COPPER_CHEST` extra: a double
    /// chest's other half hears a block change and gets the same particle.
    pub(in crate::game) fn transform_copper_chest_neighbour(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        old: BlockStateId,
        particle: &str,
    ) {
        let old = self.common.pack.assets.registry.state(old).cloned();
        let Some(old) = old else { return };
        if !sunrise_level::containers::stock_factory(&old.name)
            .is_some_and(|name| name.ends_with("copper_chest"))
        {
            return;
        }
        let kind = old
            .properties
            .get("type")
            .map(String::as_str)
            .unwrap_or("single");
        let Some(facing) = old.properties.get("facing").map(String::as_str) else {
            return;
        };
        // `ChestBlock.getConnectedDirection`: LEFT is facing.getClockWise().
        let (dx, dz) = match (kind, facing) {
            ("left", "north") => (1, 0),
            ("left", "south") => (-1, 0),
            ("left", "west") => (0, -1),
            ("left", "east") => (0, 1),
            ("right", "north") => (-1, 0),
            ("right", "south") => (1, 0),
            ("right", "west") => (0, 1),
            ("right", "east") => (0, -1),
            _ => return,
        };
        let neighbour = [pos[0] + dx, pos[1], pos[2] + dz];
        let state = lp
            .common
            .lv
            .world
            .block(neighbour[0], neighbour[1], neighbour[2]);
        self.side_post_block_game_event(
            lp,
            "minecraft:block_change",
            neighbour,
            self.side_sculk_actor(),
            Some(state),
        );
        self.transform_particle(lp, particle, neighbour);
    }

    /// `ServerLevel.destroyBlockProgress`: breaker `breaker`'s crack on `pos`
    /// (0..=9, anything else takes it away), for every player within 64 blocks.
    pub(in crate::game) fn server_destroy_block_progress(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) {
        if let Some(host) = self.server.lan.as_ref() {
            host.hub.broadcast_near(
                lp.lv.hub_level(),
                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                64.0,
                &sunrise_protocol::packets::play::Clientbound::BlockDestruction(
                    sunrise_protocol::packets::play::BlockDestruction {
                        id: breaker,
                        pos,
                        progress: if (0..10).contains(&progress) {
                            progress as u8
                        } else {
                            255
                        },
                    },
                ),
                None,
                &crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                ),
            );
        }
    }

    /// `Player.getVehicle().getBoundingBox()` for the local player's vehicle (`riding`).
    pub(in crate::game) fn riding_box(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<Aabb> {
        let id = self.server_acting_vehicle_id(lp)?;
        let lv = &lp.common.lv;
        let body = EntityId::new(id)
            .and_then(|id| lv.store.by_id(id))
            .and_then(|occupant| occupant.entity_key())
            .and_then(|key| Some((key, lv.store.base(key)?)));
        if let Some((key, base)) = body {
            if let Some(m) = lv.bodies.mobs.get(key) {
                return Some(m.bounds(base));
            }
            if let Some(b) = lv.bodies.boats.get(key) {
                return Some(entity::Entity::bounds(b, base));
            }
            if let Some(c) = lv.bodies.carts.get(key) {
                return Some(entity::Entity::bounds(c, base));
            }
            if let Some(a) = lv.bodies.armor_stands.get(key) {
                return Some(entity::Entity::bounds(a, base));
            }
            if lv.bodies.cushions.get(key).is_some() {
                let p = base.position();
                return Some(Aabb::new(
                    Vec3::new(p.x - 0.5, p.y, p.z - 0.5),
                    Vec3::new(p.x + 0.5, p.y + 0.25, p.z + 0.5),
                ));
            }
            if let Some(f) = lv.bodies.item_frames.get(key) {
                let (lo, hi) = f.bounds();
                return Some(Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                ));
            }
            if let Some(p) = lv.bodies.paintings.get(key) {
                let (lo, hi) = p.bounds();
                return Some(Aabb::new(
                    Vec3::new(lo[0], lo[1], lo[2]),
                    Vec3::new(hi[0], hi[1], hi[2]),
                ));
            }
            if let Some(t) = lv.bodies.tnts.get(key) {
                return Some(entity::Entity::bounds(t, base));
            }
            if let Some(f) = lv.bodies.falling.get(key) {
                return Some(entity::Entity::bounds(f, base));
            }
            if let Some(row) = lv.bodies.general.get(key) {
                return Some(entity::Entity::bounds(row, base));
            }
        }
        self.tracked_special_box(lp, id as i32)
    }

    pub fn save_game(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        self.save_game_with(lp, true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_world_save_starting(&self) -> bool {
        self.server.world_save_starting
    }

    pub(in crate::game) fn admit_level_save(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if self.server.world_save_starting {
            return Err("a world save is already starting".into());
        }
        self.common.admit_level_save(&lp.common)
    }

    /// Admit the save and notify mods before any player, level, or metadata writes.
    #[inline(always)]
    pub(in crate::game) fn begin_world_save(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        self.admit_level_save(lp)?;
        if !mod_api::__private::enabled_listened(mod_api::HookId::WorldSaveStart) {
            return Ok(());
        }
        struct Guard<'a, 'g>(&'a mut crate::game::ServerGame<'g>);
        impl Drop for Guard<'_, '_> {
            fn drop(&mut self) {
                self.0.server.world_save_starting = false;
            }
        }
        self.server.world_save_starting = true;
        let guard = Guard(self);
        guard.0.native_world_save_start(lp, wait);
        Ok(())
    }

    /// The autosave doesn't `wait` for the chunks to be on disk: every
    /// generated chunk is saved, hundreds at a time, encoded and written on
    /// the region writer meanwhile.
    pub fn save_game_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
    ) -> Result<()> {
        assert!(
            self.is_logical_server(),
            "save_game_with called on Client role"
        );
        self.begin_world_save(lp, wait)?;
        let owner_saved = self.save_placed_players(lp);
        self.write_world(lp, wait, owner_saved)
    }

    pub(in crate::game) fn save_world_after_players(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner_saved: bool,
    ) -> Result<()> {
        self.admit_level_save(lp)?;
        self.write_world(lp, true, owner_saved)
    }

    fn write_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wait: bool,
        owner_saved: bool,
    ) -> Result<()> {
        // `DedicatedServer.saveAllChunks` tells the management protocol's clients when a save starts and when
        // it ends without failing, for every save: the command, the autosave, the pause.
        let dedicated = self.common.is_dedicated_server();
        if dedicated {
            dedicated::events::record_server("saving", serde_json::json!({}));
        }
        let save = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            let levels_err = game.save_all_levels(lp, wait).err();
            game.save_world_metadata(lp, owner_saved)?;
            levels_err.map_or(Ok(()), Err)
        };
        if wait {
            save(self, lp)?;
            sunrise_sim::save::later::flush();
        } else {
            // Starling, the autosave: its small files go to the background writer too, so the
            // frame does not wait on storage.
            sunrise_sim::save::later::deferred(|| save(self, lp))?;
        }
        if wait
            && let Some(ownership) = self
                .server
                .session
                .0
                .root()
                .ok()
                .and_then(|r| r.ownership())
            && let Ok(mut world) = ownership.lock()
        {
            world.drain();
            if let Err(error) = world.compact_log() {
                log::warn!("Sunrise: the ownership log is not compacted: {error}");
            }
        }
        self.native_world_saved(lp, wait);
        if dedicated {
            dedicated::events::record_server("saved", serde_json::json!({}));
        }
        Ok(())
    }

    /// The hurts and melee attacks each player logged since the last call
    /// (`PlayerMotion::hurt_log`, `attack_log`), taken out.
    pub(in crate::game) fn control_hurt_log(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Value {
        fn drain(
            name: &str,
            hurt_log: &mut Vec<sunrise_sim::health::HurtRecord>,
            attack_log: &mut Vec<sunrise_sim::health::AttackRecord>,
        ) -> Value {
            let hurts: Vec<Value> = hurt_log
                .drain(..)
                .map(|r| {
                    json!({
                        "t": r.game_time, "source": r.source, "amount": r.amount,
                        "blocked": r.blocked, "taken": r.taken, "hurt": r.hurt,
                        "armor": r.armor, "toughness": r.toughness, "health": r.health,
                        "fire_ticks": r.fire_ticks, "knockback": r.knockback,
                    })
                })
                .collect();
            let attacks: Vec<Value> = attack_log
                .drain(..)
                .map(|r| {
                    json!({
                        "t": r.game_time, "target": r.target, "id": r.id, "killed": r.killed, "amount": r.amount,
                        "scale": r.scale, "crit": r.crit, "landed": r.landed, "dealt": r.dealt,
                    })
                })
                .collect();
            json!({ "name": name, "hurts": hurts, "attacks": attacks })
        }
        let mut players = Vec::new();
        if let Some(p) = lp.common.pl.player.as_mut() {
            players.push(drain("host", &mut p.hurt_log, &mut p.attack_log));
        }
        let acting = self.server.players.actor_conn();
        if let Some(host) = self.server.lan.as_ref() {
            let mut records =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            for g in host.hub.guests.iter().filter(|g| acting != Some(g.conn)) {
                let mut body = records.body_parts(g.player).expect(NO_RECORD);
                if let Some(m) = body.body.motion_mut() {
                    players.push(drain(&g.name, &mut m.hurt_log, &mut m.attack_log));
                } else if let Some((mut hurts, mut attacks)) = body.carry.logs_kept.take() {
                    // Dead, not yet respawned: what its last body logged.
                    players.push(drain(&g.name, &mut hurts, &mut attacks));
                }
            }
        }
        json!({ "ok": true, "players": players })
    }
}

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::block_entity_save_additional::BlockEntitySaveAdditionalGameExt1 as _;
