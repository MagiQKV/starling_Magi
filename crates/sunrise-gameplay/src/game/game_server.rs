use std::sync::Arc;
use sunrise_core::{geometry::Aabb, position::BlockPos};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay_common::game_master_blocks::is_game_master_block;
use sunrise_world::level::{
    Behaviours, BucketContent, LevelAccess as _, LevelEvent, PlayerEffect, Ticks,
};
use {crate::game::*, sunrise_gameplay_common::game::*};
use {
    sunrise_game_data::Result, sunrise_items::items::ItemStack,
    sunrise_level::containers::BlockEntity, sunrise_sim::entities::Experience,
    sunrise_sim::first_person_sim::Hand, sunrise_sim::save::Level,
};

pub(in crate::game) fn reset_world_progress(
    adv: &mut advancements_common::AdvState,
    stats: &mut sunrise_gameplay_common::stats::Stats,
) {
    *adv = Default::default();
    *stats = Default::default();
}

struct ActiveBreakGuard<'g, 'a> {
    game: &'g mut crate::game::ServerGame<'a>,
    depth: usize,
}

impl Drop for ActiveBreakGuard<'_, '_> {
    fn drop(&mut self) {
        self.game.server.active_player_breaks.truncate(self.depth);
    }
}

impl crate::game::ServerGame<'_> {
    /// The UUID of the player acting: the guest whose turn it is, else the host.
    pub fn acting_player_uuid(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
    ) -> [i32; 4] {
        match self.server.players.actor_uuid() {
            Some(guest) => sunrise_sim::lan::playerdata::uuid_ints(guest),
            None => self.common.level.ensure_player_uuid(),
        }
    }
    /// The box and block-effect flag of the hook `owner` cast, for `GameLevel::trigger_projectiles`.
    pub(in crate::game) fn hook_trigger(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: u128,
    ) -> Option<(Aabb, bool)> {
        let (key, hook) = self.common.own_hook(&lp.common, owner)?;
        let at = lp.common.lv.store.base(key)?.position();
        Some((
            sunrise_gameplay_common::game::fishing_common::bounds(at),
            hook.applies_block_effects(),
        ))
    }
    /// The same for the hook the acting player cast.
    pub(in crate::game) fn acting_hook_trigger(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<(Aabb, bool)> {
        self.hook_trigger(lp, self.server_own_profile_uuid(lp)?)
    }
    /// `ItemCooldowns.addCooldown` (a guest also gets the packet).
    pub fn add_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        group: Arc<str>,
        ticks: i32,
    ) {
        lp.common.pl.cooldowns.add(Arc::clone(&group), ticks);
        if self.server.players.actor_conn().is_some() {
            lp.pl.out.cooldowns.push((group, ticks));
        }
    }
    /// Joins an item only after drop hooks have seen its constructor's motion.
    pub(in crate::game) fn add_item_entity_prepared(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: i32,
        random: Option<spill_common::ItemRandom>,
    ) -> [f64; 3] {
        let velocity = self.push_item_entity(lp, stack, position, velocity, pickup_delay, random);
        let _ = self.join_item_entity(lp, self.server.next_entity, position);
        velocity
    }
    /// `ItemStack.applyAfterUseComponentSideEffects`: a used stack with a
    /// `use_cooldown` component starts its entry (`UseCooldown.apply`). A
    /// server's guest also gets `ClientboundCooldownPacket`
    /// (`ServerItemCooldowns.onCooldownStarted`), queued for their turn's end.
    pub(crate) fn apply_use_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) {
        let default = self
            .common
            .res
            .items()
            .get(&stack.item)
            .and_then(|i| i.use_cooldown.clone());
        let Some(component) = sunrise_items::cooldowns::component(stack, default.as_ref()) else {
            return;
        };
        let group = sunrise_items::cooldowns::group(stack, default.as_ref());
        let mut cancel = false;
        if let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            self.native_player_item_cooldown(
                lp,
                player,
                &name,
                &stack.item,
                component.ticks(),
                &mut cancel,
            );
        }
        if !cancel {
            self.add_cooldown(lp, group, component.ticks());
        } else if self.server.players.actor_conn().is_some() {
            // The guest's client started the cooldown itself; 0 ends it there.
            lp.pl.out.cooldowns.push((group, 0));
        }
    }
    pub(in crate::game) fn invalidate_active_player_breaks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        let dim = lp.common.lv.dim();
        for active in &mut self.server.active_player_breaks {
            if active.dim == dim && active.pos == pos {
                active.removed_by_nested = true;
            }
        }
    }

    fn break_block_precanceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<bool> {
        Ok(!self.debug_stick_can_destroy(lp, pos)?
            || !self
                .common
                .res
                .items()
                .can_destroy_block(self.common.held(&lp.common), lp.common.pl.creative)
            || self.block_action_restricted(lp, pos)
            || (!self.common.can_use_game_master_blocks(&lp.common)
                && is_game_master_block(&self.common.res.facts().get(state).name)))
    }

    pub(in crate::game) fn break_block_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Result<Option<(BlockStateId, Option<u32>)>> {
        self.with_hand(lp, Hand::Main, |game, lp| {
            let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            let mut canceled = game.break_block_precanceled(lp, pos, state)?;
            let mut exp_to_drop = None;
            if game.native_authoritative()
                && (!canceled || mod_api::__private::listened(mod_api::HookId::BreakBlock))
            {
                game.native_break_block(lp, pos, state, &mut canceled, &mut exp_to_drop);
            }
            if canceled
                || (!game.common.can_use_game_master_blocks(&lp.common)
                    && is_game_master_block(&game.common.res.facts().get(state).name))
                || game.block_action_restricted(lp, pos)
            {
                return Ok(None);
            }
            Ok(Some((state, exp_to_drop)))
        })
    }

    pub fn break_block_as_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        mut collect: Option<&mut Vec<ItemStack>>,
    ) -> Result<bool> {
        let [x, y, z] = pos;
        if !lp.common.lv.world.is_loaded_at(x, y, z)
            && !(self.native_authoritative()
                && self.load_full_chunk(lp, None, (x >> 4, z >> 4)).is_ok())
        {
            return Ok(false);
        }
        let state = lp.common.lv.world.block(x, y, z);
        let mut canceled = self.break_block_precanceled(lp, pos, state)?;
        let mut exp_to_drop = None;
        let dim = lp.common.lv.dim();
        let outstanding = self
            .server
            .active_player_breaks
            .iter()
            .any(|active| active.dim == dim && active.pos == pos);
        let removed_by_nested = if self.native_authoritative()
            && !outstanding
            && (!canceled || mod_api::__private::listened(mod_api::HookId::BreakBlock))
        {
            let depth = self.server.active_player_breaks.len();
            self.server
                .active_player_breaks
                .push(crate::game::server_side::ActivePlayerBreak {
                    dim,
                    pos,
                    removed_by_nested: false,
                });
            let guard = ActiveBreakGuard { game: self, depth };
            guard
                .game
                .native_break_block(lp, pos, state, &mut canceled, &mut exp_to_drop);
            guard.game.server.active_player_breaks[depth].removed_by_nested
        } else {
            false
        };
        if canceled
            || removed_by_nested
            || self
                .common
                .res
                .behaviours()
                .is_air(lp.common.lv.world.block(x, y, z))
        {
            return Ok(false);
        }
        if (!self.common.can_use_game_master_blocks(&lp.common)
            && is_game_master_block(&self.common.res.facts().get(state).name))
            || self.block_action_restricted(lp, pos)
        {
            return Ok(false);
        }
        let broken = state;
        let facts = self.common.res.facts().get(state).clone();
        let key = (pos[0], pos[1], pos[2]);
        self.unpack_loot(lp, container_loot_level::LootTarget::Block(key), None);
        let live = (!lp.common.pl.creative)
            .then(|| self.live_block_entity(lp, key, &facts.name))
            .flatten();
        let mut saved_data = None;
        // Mod data is encoded only if the removed block goes on to roll loot.
        let mod_source = match &live {
            Some((BlockEntity::Mod(_), _)) => Some((
                lp.common.lv.world.block_entities.generation(&key),
                lp.common.lv.world.block_names.get(&key).cloned(),
                lp.common.lv.world.block_lock(key).cloned(),
            )),
            Some((entity, _)) => {
                let saved = sunrise_sim::save::block_entity_encode::encode(
                    key,
                    entity,
                    &facts.name,
                    self.common.res.items(),
                );
                self.common
                    .pending
                    .record_from(&lp.common.lv.world, pos, saved, state);
                None
            }
            None => {
                if !lp.common.pl.creative
                    && let Some(tag) = spill_common::saved_entity(&lp.common.lv.world, pos)
                {
                    self.common.pending.record_saved(pos, &tag, state);
                    // Pots and other saved-only entities have no resident object, but
                    // this is still the original entity the break is about to remove.
                    if self.native_authoritative()
                        && mod_api::__private::listened(mod_api::HookId::BlockDrops)
                    {
                        saved_data = spill_common::packed_block_entity_payload(tag);
                    }
                }
                None
            }
        };
        let hive = match lp.common.lv.world.block_entities.get(&key) {
            Some(BlockEntity::Beehive(h)) => self
                .common
                .hive_state(&lp.common, pos)
                .map(|s| ((**h).clone(), s)),
            _ => None,
        };
        let filled_hive = hive
            .as_ref()
            .is_some_and(|(h, (honey, _))| !h.bees.is_empty() || honey.is_some_and(|l| l > 0));
        let creative = lp.common.pl.creative;
        // The block's parts first, then playerWillDestroy and Level.removeBlock.
        let crate::game::server_side::player_destroy::PlayerRemoval {
            removed,
            state,
            harvest,
            tool: held,
            broken_tool,
            dropped_standing_loot,
        } = self.player_destroy_block_removal(
            lp,
            pos,
            state,
            &facts,
            filled_hive,
            crate::game::server_side::player_destroy::StandingDrop {
                collect: collect.as_deref_mut(),
                experience: exp_to_drop,
            },
        );
        if !creative {
            if removed && harvest {
                // Block.playerDestroy: the mined statistic, the exhaustion and the drops.
                self.award_stat(lp, "mined", &facts.name, 1);
                if let Some(p) = lp.common.pl.player.as_mut() {
                    p.cause_food_exhaustion(0.005);
                }
                if let (Some((entity, _)), Some((generation, name, lock))) = (&live, mod_source) {
                    let saved = self.encode_removed_block_entity(
                        lp,
                        key,
                        entity,
                        generation,
                        &facts.name,
                        self.common.res.items(),
                    );
                    self.common.pending.record_source(
                        pos,
                        spill_common::source_snapshot(saved, name, lock.as_ref(), broken),
                    );
                }
                let silk = held
                    .as_ref()
                    .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
                // A double plant dropped at playerWillDestroy, before the tool wore.
                let canceled = if dropped_standing_loot {
                    false
                } else {
                    let stacks = self.block_loot_at(lp, pos, state, held.as_ref());
                    // Block.dropResources: the item entities, then spawnAfterBreak's
                    // experience, with the mods' say between the two.
                    let breaker = Some(self.native_acting_id(lp));
                    let block_entity_data = live
                        .as_ref()
                        .and_then(|(_, data)| data.as_ref())
                        .or(saved_data.as_ref());
                    let dropped = self.player_block_dropped(
                        lp,
                        (pos, state),
                        (breaker, held.as_ref(), block_entity_data),
                        (stacks, exp_to_drop),
                    );
                    let canceled = dropped.canceled;
                    if let Some(kept) = collect {
                        kept.extend(dropped.items.into_iter().map(|item| item.stack));
                        if dropped.experience > 0 {
                            self.spawn_orbs(
                                lp,
                                pos.map(|v| f64::from(v) + 0.5),
                                dropped.experience,
                            );
                        }
                    } else {
                        self.spawn_block_drops(lp, pos, dropped);
                    }
                    canceled
                };
                // BeehiveBlock.playerDestroy: silk touch keeps the bees in, so
                // the trigger counts them; otherwise they are out already.
                if let Some((hive, (honey, facing))) = hive {
                    let bees = if silk { hive.bees.len() as i64 } else { 0 };
                    if !silk {
                        self.hive_broken_by_player(lp, pos, hive, honey, facing);
                    }
                    self.trigger_bee_nest_destroyed(lp, broken, held.as_ref(), bees);
                }
                // InfestedBlock.spawnAfterBreak: its silverfish comes out unless the
                // tool has silk touch (#prevents_infested_spawns) or blocks don't drop.
                if facts.name.starts_with("minecraft:infested_")
                    && !silk
                    && !canceled
                    && self
                        .common
                        .ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
                {
                    let at = [
                        f64::from(pos[0]) + 0.5,
                        f64::from(pos[1]),
                        f64::from(pos[2]) + 0.5,
                    ];
                    if let Some(id) = self.spawn_mob(
                        lp,
                        "minecraft:silverfish",
                        at,
                        false,
                        sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                    ) {
                        self.mob_poof(lp, id);
                    }
                }
                // TurtleEggBlock.playerDestroy: after the drops, one egg of a
                // mined stack is taken and the rest stay.
                sunrise_threads::work::clear_work();
                self.with_level(lp, |b, level, ticks| {
                    b.turtle_egg_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                    );
                });
            }
            // IceBlock.playerDestroy: the ice melts back into water (the
            // #prevents_ice_melting tool tag holds only silk touch).
            let prevents_melting = held
                .as_ref()
                .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
            if removed {
                sunrise_threads::work::clear_work();
                self.with_level(lp, |b, level, ticks| {
                    b.ice_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                        prevents_melting,
                    );
                });
            }
            if let Some(original) = broken_tool {
                self.player_item_destroyed(lp, &original, Some(Hand::Main));
            }
        }
        self.common.pending.clear(pos);
        self.server_process_level_events(lp)?;
        Ok(removed)
    }
    /// Let go of every entity of the level (saved first): the next world
    /// opened must not inherit them, nor save them as its own.
    pub fn clear_entities(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let instance = lp.common.lv.store.lifetime().instance;
        self.common.clear_shared_entities(&mut lp.common);
        self.server.levels.0.directory_mut().retire_level(instance);
        self.clear_pending_mob_actions(lp);
        self.clear_entities_server_missing_professions();
        self.server.levels.0.clear();
    }
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn server_clear_render_caches(&mut self) {}
    #[allow(dead_code)]
    #[inline(always)]
    pub(in crate::game) fn server_expire_cracks(&mut self) {}
    #[inline(always)]
    pub(in crate::game) fn server_pick_camera_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<u32> {
        lp.common
            .pl
            .player
            .as_ref()
            .map(|p| p.entity_id as u32)
            .filter(|&id| id != 0)
    }
    #[inline(always)]
    pub(in crate::game) fn server_is_pick_camera(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        self.server_pick_camera_id(lp) == Some(id)
    }
    #[inline(always)]
    pub(in crate::game) fn server_live_remote_camera_id(&self) -> Option<u32> {
        None
    }
    #[inline(always)]
    pub(in crate::game) fn server_outline_camera_kind(
        &self,
    ) -> sunrise_world::collision_context::EntityContextKind {
        sunrise_world::collision_context::EntityContextKind::Player
    }
    #[inline(always)]
    pub(in crate::game::server_side) fn clear_entities_server_missing_professions(&mut self) {
        self.server.missing_professions.clear();
    }
    pub(crate) fn close_container_server(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        assert!(
            self.is_logical_server(),
            "close_container_server called on Client role"
        );
        self.close_station_server(lp);
        let mut returned: Vec<ItemStack> = lp.common.pl.carried.take().into_iter().collect();
        returned.extend(lp.common.pl.craft_grid.iter_mut().filter_map(Option::take));
        for stack in returned {
            if let Some(rest) = self.add_stack_to_inventory(lp, stack)
                && let Some(eye) = self.common.eye_position(&lp.common)
            {
                // AbstractContainerMenu.dropOrPlaceInInventory: `drop(stack, false)`.
                self.throw_from_eyes(lp, rest, eye, false, false);
            }
        }
        lp.common.pl.craft_size = 2;
        lp.pl.craft_table = None;
        self.server.open_container_slots = None;
        if let Some(key) = lp.common.pl.container.take() {
            if self.server.players.actor_conn().is_none() {
                self.mod_container_player_opener(lp, key, false);
            }
            // A cart's or chest boat's items go back to it.
            self.close_cart_container(lp, key);
            let last = self.container_opener_event(lp, key, false);
            if last {
                self.post_block_game_event(
                    lp,
                    "minecraft:container_close",
                    [key.0, key.1, key.2],
                    Some(sunrise_sim::mobs::Who::Player),
                    None,
                );
                self.container_edge_sound(lp, key, false);
            }
            lp.common.lv.world.modified.insert((key.0 >> 4, key.2 >> 4));
        }
        self.close_ender_chest(lp);
    }
    fn retire_worldgen_parts(&mut self) {
        self.clear_world_parts();
        self.server.worldgen_publisher = Default::default();
    }
    fn retire_worldgen_parts_if_closed(&mut self) {
        if self.server.session.0.root().is_err() {
            self.retire_worldgen_parts();
        }
    }
    /// The world's bundle retires before its lock is let go; a failed retirement is returned and keeps the lock quarantined.
    pub fn finish_close_world_server(&mut self) -> Result<()> {
        self.retire_worldgen_parts();
        self.server.server_loot.0.set(None);
        self.common.server_items = None;
        self.server.world_tables.0 = None;
        sunrise_sim::data_map_net::serve(None);
        let released = self.server.session.0.release();
        self.server.world_adopted = false;
        self.server.startup_ticket_restore_pending = false;
        released.map_err(Into::into)
    }
    /// The session adopts the opening world first; only then does it become the server's: its owner and a start without progress.
    pub(in crate::game) fn commit_world_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        opening: &mut world_loading::PreparedWorld,
        vanilla_disabled: bool,
    ) {
        if let Err((error, refused)) = self.server.session.0.adopt(opening.session.take()) {
            drop(refused);
            self.retire_worldgen_parts_if_closed();
            opening.refused = Some(error);
            return;
        }
        self.server.worldgen_publisher = Default::default();
        self.server.cmds.0.vanilla_disabled = vanilla_disabled;
        self.server.server_loot.0 = Default::default();
        self.server.world_adopted = false;
        self.server.owner_migration = opening.owner_migration;
        sunrise_level::crash::set_detail(
            "World",
            format!("{} ({})", opening.level.name, opening.save_root.display()),
        );
        self.common.score.reset_for_world_open();
        reset_world_progress(&mut self.common.adv, &mut lp.common.pl.stats);
        lp.common.pl.reset_advancements();
        lp.pl.reset_advancements();
    }
    pub fn finish_open_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut prepared: world_loading::PreparedWorld,
    ) -> Result<function_pack_stack::PackStack> {
        let features = prepared.level.enabled_features.clone();
        let opened = self.open_world_datapacks(lp, &features, Some(&mut prepared));
        if let Some(refused) = prepared.refused.take() {
            return Err(refused.into());
        }
        let (stack, terrain) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                if prepared.session.is_taken() {
                    if let Err(released) = self.server.session.0.release() {
                        log::error!("Sunrise: {released}");
                    }
                    self.retire_worldgen_parts_if_closed();
                }
                return Err(error.diagnostic().into());
            }
        };
        let world_loading::PreparedTerrain {
            shapes,
            configured_levels,
            world,
            game_time,
            weather,
            streaming,
            save,
            locator,
        } = terrain.expect("opening a world prepares its terrain");
        self.common.level_data.game_time = game_time;
        self.common.level_data.weather = weather;
        let world_loading::PreparedWorld {
            level,
            rand_sequences,
            ..
        } = prepared;
        let dim = Dim::try_from_id(&level.dimension)
            .ok_or_else(|| format!("{}: no such level", level.dimension))?;
        lp.common.lv.end.set_locator(locator);
        self.server.level_shapes = shapes;
        let root = self.common.options.resources.clone();
        self.common.damage_tag_generation = self.common.damage_tag_generation.wrapping_add(1);
        // A code-mod switch can have rebuilt the root since `Game::new`.
        self.server.structure_spawns =
            sunrise_sim::mobs::spawn_selection::StructureSpawns::load(&root);
        // Native tag reads use the lock to tell that the tag tables are ready.
        self.server.session.0.publish_tables();
        self.resolve_parts_with_features(lp, level.enabled_features.as_arc().clone())?;
        self.refresh_recipe_property_context();
        // Warm this world's pack-aware loot data before gameplay can unpack
        // a container's pending table on its first inventory access.
        self.load_server_loot();
        // MinecraftServer's constructor reads CustomBossEvents before any
        // server event.
        self.server.bosses = Default::default();
        self.load_bossbars();
        // ServerLevel's constructor reads its Raids saved data before any
        // server event; their randoms are seeded on the first raid tick.
        if self.common.is_logical_server() {
            self.read_raids_for(lp, dim);
        }
        self.announce_data_bound(
            lp,
            mod_api::TagsUpdateCause::ServerDataLoad { reload: false },
        );
        self.announce_data_maps_updated(lp, mod_api::DataMapsUpdateCause::ServerReload);
        self.sync_recipe_content(lp);
        self.server.restore_player_state = true;
        self.server.rand_sequences = rand_sequences;
        // ServerLevel.getWorldBorder: the level in place reads its own saved
        // border when it is made, before any command (the parked levels read
        // theirs in `open_level`).
        lp.common.lv.border = self.load_border(dim);
        self.set_mode_id(lp, level.mode());
        lp.common.pl.previous_mode = level
            .previous_game_mode
            .map(sunrise_gameplay_common::game_modes::mode_from_id);
        let mut inventory = self.load_saved_inventory(lp, &level);
        if lp.common.pl.creative && level.inventory.is_empty() && level.position.is_none() {
            for (i, name) in [
                "minecraft:grass_block",
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                "minecraft:torch",
                "minecraft:oak_log",
                "minecraft:chest",
                "minecraft:furnace",
                "minecraft:diamond_pickaxe",
            ]
            .iter()
            .enumerate()
            {
                inventory[i] = Some(ItemStack {
                    item: Arc::from(*name),
                    count: 1,
                    damage: 0,
                    extra: None,
                });
            }
        }
        let (yaw, pitch) = self
            .common
            .options
            .look
            .unwrap_or((level.rotation[0], level.rotation[1]));
        lp.common.pl.yaw = yaw;
        lp.common.pl.pitch = pitch;
        lp.common.pl.selected = level.selected_slot.clamp(0, 8) as usize;
        self.bind_chunk_disk_worker(&save, dim);
        self.install_save_codec_context(lp, &save);
        let old_world = match self.adopt_world(lp, dim, world) {
            Ok(old_world) => old_world,
            Err(error) => {
                self.retire_worldgen_parts();
                return Err(error);
            }
        };
        lp.lv.streaming = streaming;
        lp.lv.chunk_spawn_enemies = true;
        lp.common.pl.inventory = inventory;
        lp.lv.save.0 = self.with_profession_save_snapshot(save);
        drop(old_world);
        // MinecraftServer.prepareLevels restores the saved tickets after the
        // built-in levels have been published.
        lp.lv.chunk_ticking.tickets = Default::default();
        self.server.startup_ticket_restore_pending =
            self.common.options.execution_role.is_logical_server();
        // The ride the player's file names, once the vehicle is in the world.
        self.server.pending_vehicle = level.root_vehicle;
        self.common.level = level;
        self.check_mod_mismatch(lp);
        self.server.world_adopted = true;
        if self.common.options.execution_role.is_logical_server() {
            self.common
                .options
                .save_failure_diagnostics
                .register(lp.lv.save.0.save_failure_reporter());
        }
        // ServerRecipeBook.loadUntrusted: recipes the manager does not have are dropped.
        let index = &server_world_stations!(self).recipe_index;
        let book = &mut self.common.level.recipe_book;
        book.recipes.retain(|r| index.contains(r));
        book.to_be_displayed.retain(|r| index.contains(r));
        self.refresh_infiniburn(lp);
        let preset = self
            .with_world_dir(sunrise_sim::save::WorldGen::read)
            .flatten()
            .map(|w| w.preset);
        lp.common.lv.world_flat = preset == Some(sunrise_sim::save::WorldPreset::Flat);
        self.server.world_debug = preset == Some(sunrise_sim::save::WorldPreset::Debug);
        lp.common.lv.block_ticks = Ticks::new(self.common.level.seed as i32);
        lp.lv.tick_chunks.clear();
        self.clear_entities(lp);
        lp.common.pl.player.clear();
        lp.common.pl.sleeping = None;
        lp.common.pl.sleep_timer = 0;
        self.server.player_beds.clear();
        lp.common.pl.spawn = None;
        let legacy_spawn = self
            .common
            .level
            .spawn
            .filter(|s| Some(s.map(|v| v.floor() as i32)) != self.common.level.world_spawn);
        lp.pl.respawn = respawn_anchor::RespawnState::loaded(
            self.common.level.respawn_elsewhere.clone(),
            legacy_spawn,
        );
        lp.pl
            .data
            .recipe_book
            .clone_from(&self.common.level.recipe_book);
        lp.pl
            .data
            .persistent
            .clone_from(&self.common.level.player_extra);
        lp.pl
            .data
            .last_death
            .clone_from(&self.common.level.last_death);
        lp.pl.data.xp_seed = self.common.level.xp_seed;
        self.server.spawn_origin = None;
        self.server.spawn_hook_fired = false;
        self.server.spawn_hook_cancelled = false;
        self.server.spawn_spiral = Default::default();
        self.server.player_spawn = None;
        self.server.trader = Default::default();
        self.server.cat = Default::default();
        self.common.creatures.custom_spawners.clear();
        lp.common.pl.portal_player = Default::default();
        lp.common.lv.portal_sections = Default::default();
        self.server.portals = Default::default();
        lp.common.pl.experience = Experience {
            level: self.common.level.xp_level,
            progress: self.common.level.xp_progress,
            total: self.common.level.xp_total,
        };
        lp.common.pl.player_score = self.common.level.player_score;
        self.restore_effects(lp);
        lp.common.pl.mining = None;
        lp.common.pl.container = None;
        lp.lv.anims = sunrise_level::block_entity_ticks::BlockEntityLevelTicks::default();
        lp.common.pl.carried = None;
        lp.common.pl.using = None;
        lp.lv.streaming.radius =
            sunrise_gameplay_common::game::streaming_radius::streaming_radius_for(
                self.server.settings.render_distance,
                None,
            );
        let facts = self.common.dimension_type_of(dim);
        lp.lv.streaming.sky_light = facts.height.has_skylight;
        if let Err(error) = self.load_world_state(lp) {
            self.retire_worldgen_parts();
            return Err(error);
        }
        self.load_scoreboard();
        self.import_legacy_portal_arrivals();
        if let Err(error) = self.open_configured_levels(lp, &configured_levels) {
            self.retire_worldgen_parts();
            return Err(error);
        }
        Ok(stack)
    }
    /// `Block.fallOn` for item `id`, which fell `distance` onto the block at `on`
    /// (`Entity.checkFallDamage`): a mod block's `fall_on` Part hears it, through the same
    /// `block_contact::fall` as a player's and a mob's landing. An item takes no fall damage.
    /// Nothing is lent or built unless a Part of that block listens.
    pub fn item_fall_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        on: sunrise_core::position::BlockPos,
        distance: f64,
    ) {
        let state = lp.common.lv.world.block(on.x, on.y, on.z);
        if !sunrise_sim::block_contact::fall_listens(state) {
            return;
        }
        let mut lent = match sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world) {
            Ok(lent) => lent,
            Err(refusal) => {
                log::warn!("Sunrise: item {id} fall_on skipped, level random is lent: {refusal:?}");
                return;
            }
        };
        // A fall_on Part can unwind: settle the level random before resuming the panic.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let rides = crate::game::server_side::mob_rides::ServerMobRides::from_parts(
                lp.common.lv.store.view(),
                self.server.levels.0.directory(),
                &self.server.players,
            );
            let mut level = sunrise_sim::health::DamageLevel::lent(
                &lp.common.lv.world,
                self.common.level_data.game_time,
                self.common.pack.assets.registry,
                &mut lent,
                Some(server_world_items!(self)),
                Some(&self.common.pack.block_registries),
                &self.common.damage_hooks,
                server_damage_tags!(self),
                &rides,
            )
            .with_clocks(self.common.ui.clocks.loot_values())
            .with_effects(crate::game::entity_server::hit_effects_of!(lp; self, None));
            let contact = sunrise_sim::block_contact::Contact {
                entity: id as i32,
                kind: "minecraft:item",
                state,
                position: on,
            };
            let _ = sunrise_sim::block_contact::fall(&mut level, contact, distance, 0.0);
        }));
        if let Err(refusal) = lent.give_back(&mut lp.common.lv.world) {
            log::error!(
                "Sunrise: item {id} fall_on could not settle the level random: {refusal:?}"
            );
        }
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }
    /// An item-specific POV outline ray at the current rotation and block reach.
    pub(in crate::game::server_side) fn item_pick(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<Hit> {
        if let Some(hit) = self.server.forced_hit {
            return Some(hit);
        }
        let (origin, direction) = self.aim(lp)?;
        self.clip_ray(lp, origin, direction, lp.common.pl.block_reach)
    }
    /// `LivingEntity.startSleeping`: the player takes the bed whose head
    /// `head` names, moved onto it and asleep from now on. False when the
    /// bed gives no shape to lie on.
    pub(in crate::game::server_side) fn lie_in_bed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> bool {
        // The shape the bed gives the player to lie on (`getSleepHeight`).
        // A straw bed's head answers with its foot's shape, and with no foot
        // of its own there is none, so the player stays up as
        // `startSleeping` returning false leaves them.
        let Some(at) = self.sleeping_position(lp, head) else {
            return false;
        };
        // LivingEntity.startSleeping: stopRiding once the bed is valid.
        self.stop_riding(lp);
        lp.common.pl.mining = None;
        self.server_set_acting_attack(lp, false);
        self.server_set_acting_use(lp, false);
        lp.common.pl.using = None;
        lp.common.pl.sleeping = Some(head);
        lp.common.pl.sleep_timer = 0;
        lp.pl.woke_from = None;
        // LivingEntity.startSleeping and ServerPlayer.startSleeping: setPosToBed
        // and connection.teleport.
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = at;

            p.velocity = Vec3::ZERO;
            let _ = p.set_sleeping(true);
            p.pitch = 0.0;
            p.queue_teleport([false; 3]);
        }
        lp.common.pl.pitch = 0.0;
        if self.server.players.actor_conn().is_none() {
            self.common.previous_position = at;
            self.sync_local_player_ticket_seat(lp);
        }
        self.occupy_bed(lp, head);
        true
    }
    /// The saved player's hands, armor, body, saddle and ender chest go in
    /// their fields; the 36 inventory slots come back.
    pub fn load_saved_inventory(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: &Level,
    ) -> Vec<Option<ItemStack>> {
        let mut inventory = vec![None; 36];
        lp.common.pl.armor = [None, None, None, None];
        lp.common.pl.offhand = None;
        lp.common.pl.equipment = Default::default();
        lp.pl.ender_items = if level.ender_items.len() == 27 {
            level.ender_items.clone()
        } else {
            vec![None; 27]
        };
        for (slot, id, count, damage) in &level.inventory {
            let stack = ItemStack {
                item: Arc::from(id.as_str()),
                count: *count,
                damage: *damage,
                extra: level.inventory_components.get(slot).cloned(),
            };
            if (100..104).contains(slot) {
                lp.common.pl.armor[usize::from(103 - slot)] = Some(stack);
            } else if *slot == 150 {
                lp.common.pl.offhand = Some(stack);
            } else if let Some(equipment_slot) = sunrise_sim::save::equipment_slot(*slot) {
                lp.common.pl.equipment.set(equipment_slot, Some(stack));
            } else if let Some(cell) = inventory.get_mut(usize::from(*slot)) {
                *cell = Some(stack);
            }
        }
        inventory
    }
    fn count_block_container_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        name: &str,
    ) {
        let stat = match name {
            "minecraft:chest" => "open_chest",
            "minecraft:trapped_chest" => "trigger_trapped_chest",
            "minecraft:barrel" => "open_barrel",
            "minecraft:hopper" => "inspect_hopper",
            "minecraft:dropper" => "inspect_dropper",
            "minecraft:dispenser" => "inspect_dispenser",
            n if sunrise_gameplay_common::chests::is_shulker_box(n) => "open_shulker_box",
            _ => "",
        };
        if !stat.is_empty() {
            self.award_custom_stat(lp, stat, 1);
        }
        // Opening a piglin-guarded container angers the piglins who see it.
        if self.guarded_by_piglins(name) {
            self.anger_piglins(lp, true);
        }
    }

    /// Menus opened by PlayerEffect::OpenMenu.
    pub fn open_block_effect_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        if self.fake_blocks(lp, mod_api::FakeEffect::Menu) {
            return;
        }
        let name = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
            .name
            .clone();
        let key = (pos[0], pos[1], pos[2]);
        if self.chest_menu_blocked(lp, key, &name) {
            // The use still succeeds, but no menu, stat or piglin anger.
            return;
        }
        // BaseContainerBlockEntity.createMenu: a lock the opener cannot
        // unlock refuses the menu with vanilla's action bar and sound.
        if self.server.players.actor_conn().is_none() {
            if self.container_fenced(lp, key) {
                return;
            }
            // ChestBlock.useWithoutItem counts the use although the lock kept the menu.
            if self.refuse_locked_container(lp, key, &name) {
                self.count_block_container_use(lp, &name);
                return;
            }
        }
        if &*name == "minecraft:lectern" {
            self.server_request_lectern(lp, pos);
            return;
        }
        if sunrise_level::command_block::Mode::of_block(&name).is_some() {
            self.server_request_command_block(lp, key);
            return;
        }
        // The game master blocks' screens open on the player's own client
        // (`BlockEntity.usedBy`); the server has nothing to open.
        if matches!(
            &*name,
            "minecraft:structure_block"
                | "minecraft:jigsaw"
                | "minecraft:test_block"
                | "minecraft:test_instance_block"
        ) {
            return;
        }
        // SignBlock.useWithoutItem: the text editor, not a container.
        let block = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if self.common.res.facts().get(block).sign_form().is_some() {
            self.use_sign_empty_hand(lp, pos);
            return;
        }
        if &*name == "minecraft:crafting_table" {
            lp.common.pl.craft_size = 3;
            lp.pl.craft_table = Some(pos);
        } else if &*name == "minecraft:ender_chest" {
            if let Some(conn) = self.server.players.actor_conn() {
                let (open, locked) = self.authorize_block_use(lp, conn, key);
                if open != sunrise_gameplay_common::game::lan_actions::MenuOpen::Opened {
                    if locked {
                        self.count_block_container_use(lp, &name);
                    }
                    return;
                }
            }
            self.open_ender_chest(lp, key);
            // EnderChestBlock.useWithoutItem
            self.award_custom_stat(lp, "open_enderchest", 1);
            self.anger_piglins(lp, true);
            // Guests start the opener only when the handoff installs their menu.
            // EnderChestBlockEntity.startOpen: the first opener's CONTAINER_OPEN.
            if self.server.players.actor_conn().is_none()
                && self.container_opener_event(lp, key, true)
            {
                self.post_block_game_event(
                    lp,
                    "minecraft:container_open",
                    [key.0, key.1, key.2],
                    Some(sunrise_sim::mobs::Who::Player),
                    None,
                );
                self.container_edge_sound(lp, key, true);
            }
        } else if matches!(&*name, "minecraft:beacon" | "minecraft:enchanting_table")
            && self.open_station(lp, pos, &name)
        {
            // Station menus whose block has a block entity, not a container.
            lp.common
                .lv
                .world
                .block_entities
                .get_or_insert_with(key, || {
                    BlockEntity::for_block(&name).unwrap_or(BlockEntity::Chest(Vec::new()))
                });
        } else if sunrise_gameplay_common::chests::is_shulker_box(&name)
            && !self.shulker_can_open(lp, pos)
        {
            // ShulkerBoxBlock.canOpen: the lid has no room; nothing opens.
        } else if let Some(entity) = BlockEntity::for_block(&name) {
            lp.common
                .lv
                .world
                .block_entities
                .get_or_insert_with(key, || entity);
            if let Some(conn) = self.server.players.actor_conn() {
                let (open, locked) = self.authorize_block_use(lp, conn, key);
                if open != sunrise_gameplay_common::game::lan_actions::MenuOpen::Opened {
                    if locked {
                        self.count_block_container_use(lp, &name);
                    }
                    return;
                }
            }
            sunrise_level::spans::time("open_loot", || self.unpack_opened_loot(lp, key, &name));
            let centre = [
                f64::from(key.0) + 0.5,
                f64::from(key.1) + 0.5,
                f64::from(key.2) + 0.5,
            ];
            sunrise_level::spans::time("open_maps", || {
                self.resolve_container_maps(lp, key, centre);
            });
            lp.common.pl.container = Some(key);
            self.server.open_container_slots =
                Some((key, self.common.open_container_size(&lp.common)));
            // ChestMenu and ShulkerBoxMenu start the opener in their constructors.
            // For a guest, open_block_menu does that after the turn's handoff.
            let first = self.server.players.actor_conn().is_none()
                && self.container_opener_event(lp, key, true);
            if first {
                self.post_block_game_event(
                    lp,
                    "minecraft:container_open",
                    [key.0, key.1, key.2],
                    Some(sunrise_sim::mobs::Who::Player),
                    None,
                );
            }
            self.count_block_container_use(lp, &name);
            if first {
                self.container_edge_sound(lp, key, true);
            }
        } else if self.common.mod_menu_at(&lp.common, key).is_some() {
            if let Some(conn) = self.server.players.actor_conn()
                && self.authorize_block_use(lp, conn, key).0
                    != sunrise_gameplay_common::game::lan_actions::MenuOpen::Opened
            {
                return;
            }
            if !self.common.open_mod_menu(&mut lp.common, key) {
                return;
            }
            // A mod block's container (`native_block_entity_container`).
            lp.common.pl.container = Some(key);
            if self.server.players.actor_conn().is_none() {
                self.mod_container_player_opener(lp, key, true);
            }
        } else if self.open_station(lp, pos, &name) {
            // Workstation menus: game/blocks/stations.rs.
        } else {
            self.server_send_overlay_message(
                lp,
                sunrise_game_data::text::Text::literal(format!(
                    "{} is not available yet",
                    name.trim_start_matches("minecraft:").replace('_', " ")
                )),
            );
            return;
        }
        self.server_set_acting_use(lp, false);
    }
    /// `ExperienceOrb.followNearbyPlayer`'s candidates: each orb goes for the
    /// nearest living player within 8 blocks, the host's own or a guest. Each
    /// is the player's feet, the point the orb homes on and the player's UUID.
    pub fn orb_followed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<xp_orb_targeting::OrbCandidate> {
        let spectator = self.common.spectator(&lp.common);
        let player = lp.common.pl.player.as_ref().filter(|p| {
            !p.health.dead_or_dying() && !spectator && !self.server.players.actor_fake()
        });
        // ExperienceOrb.followNearbyPlayer: each orb goes for the nearest
        // living player within 8 blocks, the host's own or a guest.
        let uuid = self
            .common
            .level
            .player_uuid
            .map(sunrise_sim::lan::playerdata::ints_uuid);
        let mut followed: Vec<xp_orb_targeting::OrbCandidate> = player
            .map(|p| {
                let feet = [p.position.x, p.position.y, p.position.z];
                let eye = f64::from(p.dimensions.eye_height);
                (
                    feet,
                    [feet[0], feet[1] + eye / 2.0, feet[2]],
                    uuid,
                    p.entity_id as u32,
                )
            })
            .into_iter()
            .collect();
        if let Some(host) = self.server.lan.as_ref() {
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            followed.extend(
                host.hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                    .filter(|g| {
                        g.placed
                            && g.participates_in_player_simulation()
                            && g.loaded
                            && !g.body.death.dead
                            && g.body.body.health() > 0.0
                    })
                    .filter(|g| !g.spectator())
                    .map(|g| {
                        let p = g.position();
                        (
                            p,
                            [p[0], p[1] + g.eye_height() / 2.0, p[2]],
                            Some(g.uuid),
                            g.entity_id as u32,
                        )
                    }),
            );
        }
        followed
    }
    pub(in crate::game) fn spawn_falling_block_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: BlockStateId,
        position: Vec3,
        velocity: Vec3,
        drop_item: bool,
        damage: sunrise_sim::falling_block::Damage,
    ) -> Option<u32> {
        if self.entity_ids_exhausted() {
            return None;
        }
        let id = self.take_entity_id();
        let mut base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id)?,
            mod_api::__private::entity_types::FALLING_BLOCK,
            sunrise_sim::save::random_uuid(),
            position,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        let body = FallingBlock {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            state,
            blocks_building: true,
            start_pos: BlockPos::containing(position),
            previous: position,
            age: 0,
            no_gravity: false,
            ground: Default::default(),
            fire_ticks: 0,
            sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
            drop_item,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            damage,
            saved: None,
            portal: Default::default(),
        };
        let key = self.admit_new_falling(lp, base, sunrise_sim::store::cold::ColdBase::new(), body);
        if !self.announce_fresh_join(lp, key, id) {
            return None;
        }
        self.lan_add_joined(lp, key);
        Some(id)
    }

    pub fn server_process_level_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let events = std::mem::take(&mut lp.common.lv.level_events);
        self.server_process_events(lp, events, None)
    }

    /// Handles `events` in order; a contextual event of `cause`'s source is delivered with that cause as captured.
    pub(in crate::game) fn server_process_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut events: Vec<LevelEvent>,
        cause: Option<crate::game::server_side::native_game_event_context::GameEventCause>,
    ) -> Result<()> {
        if mod_api::__private::listened(mod_api::HookId::ServerLevelEvent)
            && !crate::game::native_hooks::server_level_event::LevelEventsAsked::marked()
        {
            events.retain(|event| match *event {
                LevelEvent::LevelEvent { id, pos, data, .. } => {
                    !self.server_level_event_canceled(lp, id, [pos.x, pos.y, pos.z], data, false)
                }
                _ => true,
            });
        }
        self.lan_record_events(lp, &events);
        dispense_fixture::record_events(&events);
        for event in events {
            match event {
                LevelEvent::LevelEvent { .. } => {}
                LevelEvent::ContainerLootTable { pos, tag } => {
                    let key = (pos.x, pos.y, pos.z);
                    if let Some(mut entity) = lp.common.lv.world.block_entities.remove(&key) {
                        self.take_loot_table(lp, key, &tag, &mut entity);
                        lp.common.lv.world.block_entities.insert(key, entity);
                        lp.common.lv.world.modified.insert((pos.x >> 4, pos.z >> 4));
                    }
                }
                LevelEvent::CreakingHeartRemoved { pos, creaking } => {
                    self.creaking_heart_remove_protector(lp, (pos.x, pos.y, pos.z), creaking);
                }
                LevelEvent::SculkShriekerRemoved {
                    pos,
                    old,
                    warning_level,
                } => {
                    self.shrieker_respond(lp, (pos.x, pos.y, pos.z), old, warning_level);
                }
                // A prime the mods refused is silent: no fuse sound, no game event.
                LevelEvent::Sound { pos, ref sound, .. }
                    if self.server.tnt_refused == Some(pos)
                        && &**sound == "minecraft:entity.tnt.primed" => {}
                LevelEvent::GameEvent {
                    pos,
                    event: "minecraft:prime_fuse",
                    ..
                } if self.server.tnt_refused == Some(pos) => self.server.tnt_refused = None,
                LevelEvent::Sound {
                    pos,
                    sound,
                    source,
                    volume,
                    pitch,
                } => {
                    let c = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    let name = if matches!(
                        source,
                        Some(sunrise_world::level::LevelSoundSource::BlockPlacement { .. })
                    ) || sound.contains(':')
                    {
                        sound.to_string()
                    } else {
                        format!("minecraft:{sound}")
                    };
                    match source {
                        Some(sunrise_world::level::LevelSoundSource::Blocks) => self
                            .server_play_sound_on(
                                mod_api::SoundSource::Blocks.index(),
                                &name,
                                c,
                                volume,
                                pitch,
                            ),
                        Some(sunrise_world::level::LevelSoundSource::BlockPlacement { except }) => {
                            self.server_play_placement_sound(&name, c, volume, pitch, except);
                        }
                        None => self.server_play_sound(&name, c, volume, pitch),
                    }
                }
                // Handled as the behaviour emits it (GameLevel::emit).
                LevelEvent::DropResources { pos, state } => {
                    self.with_level(lp, |_, level, _| level.drop_resources_now(pos, state));
                }
                LevelEvent::FallingBlock {
                    pos,
                    state,
                    hurt_per_distance,
                } => {
                    let mut damage = sunrise_sim::falling_block::Damage::falling(
                        &self.common.res.facts().get(state).name,
                    );
                    if let Some(per_distance) = hurt_per_distance {
                        damage.hurt_entities = true;
                        damage.per_distance = per_distance;
                    }
                    let p = Vec3::new(
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    );
                    let _ = self.spawn_falling_block_entity(lp, state, p, Vec3::ZERO, true, damage);
                }
                LevelEvent::Player { pos, effect, .. } => match effect {
                    PlayerEffect::OpenMenu => {
                        self.open_block_effect_menu(lp, [pos.x, pos.y, pos.z])
                    }
                    PlayerEffect::Sleep if self.beds_destroy_on_use(lp) => {
                        self.destroy_bed_on_use(lp, [pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::Sleep => self.try_sleep(lp, [pos.x, pos.y, pos.z]),
                    PlayerEffect::GiveItem(item) => {
                        if let Some(rest) = self.add_stack_to_inventory(
                            lp,
                            ItemStack {
                                item,
                                count: 1,
                                damage: 0,
                                extra: None,
                            },
                        ) {
                            self.pop_resource(lp, [pos.x, pos.y, pos.z], rest);
                        }
                    }
                    // Popped as the behaviour emits it (GameLevel::emit).
                    PlayerEffect::DropItem(_) => {}
                    PlayerEffect::EatCake => {
                        // CakeBlock.eat
                        self.award_custom_stat(lp, "eat_cake_slice", 1);
                        if let Some(p) = lp.common.pl.player.as_mut() {
                            let food = &mut p.health.food;
                            food.food = (food.food + 2).min(20);
                            food.saturation = (food.saturation + 0.4).min(food.food as f32);
                        }
                    }
                    PlayerEffect::RespawnAnchor => {
                        self.respawn_anchor_used(lp, [pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::InteractLoot(_) => {}
                },
                LevelEvent::PrimeTnt { pos, rot } => self.prime_tnt_event(lp, pos, rot),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "dispense",
                } => self.dispense_from(lp, pos, state)?,
                LevelEvent::BlockEvent {
                    pos, kind: "golem", ..
                } => self.check_golem_spawn(lp, [pos.x, pos.y, pos.z])?,
                LevelEvent::BlockEvent {
                    pos,
                    kind: "command_block",
                    ..
                } => self.command_block_tick(lp, pos),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "structure_block",
                    ..
                } => self.structure_block_neighbor_changed(lp, (pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block",
                    ..
                } => self.test_block_neighbor_changed(lp, (pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block_tick",
                    ..
                } => self.reset_test_block(lp, (pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "brushable",
                    ..
                } => self.brushable_tick(lp, [pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos, kind: "hatch", ..
                } => {
                    // FrogspawnBlock.hatchFrogspawn: 2-5 tadpoles.
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    self.server_play_sound("minecraft:block.frogspawn.hatch", at, 1.0, 1.0);
                    let count = 2 + lp
                        .common
                        .lv
                        .world
                        .random
                        .get_mut()
                        .next_int_bound(4)
                        .unwrap_or(0);
                    for _ in 0..count {
                        // getRandomTadpolePositionOffset: 0.2..0.8 inside the block.
                        let r = lp.common.lv.world.random.get_mut();
                        let off = |r: &mut sunrise_core::random::LevelRandom| {
                            f64::from(r.next_float()) * 0.6 + 0.2
                        };
                        let (dx, dz) = (off(r), off(r));
                        let spawn = [
                            f64::from(pos.x) + dx,
                            f64::from(pos.y) - 0.5,
                            f64::from(pos.z) + dz,
                        ];
                        let _ = self.spawn_mob(
                            lp,
                            "minecraft:tadpole",
                            spawn,
                            true,
                            sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                        );
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    kind: "hatch_sniffer",
                    ..
                } => self.hatch_sniffer(lp, [pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "hatch_turtles",
                } => self.hatch_turtles(lp, [pos.x, pos.y, pos.z], state),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "portal_spawn",
                    ..
                } => self.portal_spawn(lp, [pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "spawn_ghastling",
                } => self.spawn_ghastling(lp, [pos.x, pos.y, pos.z], state),
                LevelEvent::GameEvent { pos, event, state } => {
                    self.sculk_level_event(lp, pos, event, state)
                }
                LevelEvent::ContextualGameEvent { at, event, context } => {
                    match cause.filter(|cause| context.source_entity == Some(cause.entity)) {
                        Some(cause) => self.post_captured_game_event(lp, event, at, cause),
                        None => {
                            self.post_contextual_game_event(lp, event, at, context);
                        }
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "shrieker_respond",
                } => self.shrieker_block_event(lp, pos, state),
                LevelEvent::BlockEntityEvent { pos, a, b, .. } => {
                    self.block_entity_event(lp, [pos.x, pos.y, pos.z], a, b)
                }
                // NoteBlock.getCustomSoundId: the skull above's note block sound,
                // played at volume 3 (vanilla's pitch for a head is 1).
                LevelEvent::BlockEvent {
                    pos,
                    kind: "note_custom_sound",
                    ..
                } => {
                    if let Some(BlockEntity::Skull(skull)) = lp
                        .common
                        .lv
                        .world
                        .block_entities
                        .get(&(pos.x, pos.y + 1, pos.z))
                        && let Some(sound) = skull.note_block_sound.clone()
                    {
                        let at = [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                        ];
                        self.server_play_sound(&sound, at, 3.0, 1.0);
                    }
                }
                // The block at `pos` has just replaced `state`: Block.pushEntitiesUp.
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "push_entities_up",
                } => {
                    self.push_entities_up(
                        lp,
                        pos,
                        state,
                        lp.common.lv.world.block(pos.x, pos.y, pos.z),
                        |_, _lp| true,
                    );
                }
                LevelEvent::PushEntitiesUp { pos, old, new } => {
                    self.push_entities_up(lp, pos, old, new, |_, _lp| true);
                }
                LevelEvent::GrowTree { .. }
                | LevelEvent::PlaceFeature { .. }
                | LevelEvent::BlockEvent { .. } => {}
            }
        }
        Ok(())
    }
    pub(in crate::game) fn rebuild_chunk_tickets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        notify: bool,
    ) {
        let rule = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let mut players: Vec<(sunrise_sim::ticket_levels::Occupant, (i32, i32), bool)> =
            self.server.lan.as_ref().map_or_else(Vec::new, |h| {
                let level = lp.lv.hub_level();
                h.hub
                    .guests
                    .iter()
                    .filter(|g| h.hub.here(level, g))
                    .filter(|g| !g.is_fake()) // fake players hold small forced tickets below
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                    .map(|g| {
                        (
                            sunrise_sim::ticket_levels::Occupant::Guest(g.uuid),
                            g.ticket_chunk(),
                            g.spectator(),
                        )
                    })
                    .collect()
            });
        if let Some(p) = lp.common.pl.player.as_ref() {
            players.push((
                sunrise_sim::ticket_levels::Occupant::Local,
                (
                    (p.position.x.floor() as i32) >> 4,
                    (p.position.z.floor() as i32) >> 4,
                ),
                self.common.spectator(&lp.common),
            ));
        }
        // A spectator the rule skips is still a player: a game that has one
        // must not take the headless fixtures' tick-everywhere case below.
        let any_player = !players.is_empty();
        let seats: Vec<sunrise_sim::ticket_levels::Seat> = players
            .into_iter()
            .filter(|&(_, _, spectator)| {
                sunrise_gameplay_common::game_modes::loads_chunks(rule, spectator)
            })
            .map(|(who, chunk, _)| (who, chunk))
            .collect();
        let sources = (!self.common.options.execution_role.is_client() || any_player).then(|| {
            sunrise_sim::ticket_levels::Sources {
                // Filled from the seats by `update_occupied`.
                players: Vec::new(),
                forced: lp.lv.streaming.forced.iter().copied().collect(),
                // Filled from the `PORTAL` tickets by `update`.
                portal: Vec::new(),
                spawn: Vec::new(),
                // EnderDragonFight.tick: while a player watches the fight, the arena holds a
                // `DRAGON` ticket of radius 9 at (0, 0), so its island ticks out to 7 chunks
                // whatever the watcher's simulation distance. The fight is where the type has one.
                dragon: (self.dimension_type(lp).has_ender_dragon_fight
                    && lp.lv.fight.arena_watched())
                .then_some((0, 0)),
                viewed: {
                    let mut viewed = self.viewed_tickets(lp);
                    if lp.lv.streaming.has_async_requests() {
                        viewed.extend(lp.lv.streaming.async_requests().map(|center| {
                            sunrise_sim::ticket_levels::ViewedTicket {
                                center,
                                radius: 0,
                                ticking: false,
                            }
                        }));
                        viewed.sort_unstable();
                        viewed.dedup();
                    }
                    viewed
                },
                view_distance: self.server.settings.render_distance.clamp(2, 32),
                simulation_distance: self.server.settings.simulation_distance.max(2),
            }
        });
        // The levels' changes are kept only for a listener, so that a tick
        // with none looks at no chunk.
        lp.lv.chunk_ticking.tickets.record_changes(
            notify
                && self.common.is_logical_server()
                && mod_api::__private::listened(mod_api::HookId::ChunkTicketLevelUpdated),
        );
        self.sync_local_player_ticket_seat(lp);
        if let Some(h) = self.server.lan.as_mut() {
            let level = lp.lv.hub_level();
            for event in h.hub.take_section_events(level, rule) {
                lp.lv
                    .chunk_ticking
                    .tickets
                    .record_player_section_change(event.occupant, event.to);
            }
        }
        lp.lv.chunk_ticking.tickets.update_occupied(&seats, sources);
        if notify {
            self.run_chunk_ticket_level_updates(lp);
        }
    }

    pub(in crate::game) fn sync_local_player_ticket_seat(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if self.server.players.actor_conn().is_some() {
            return;
        }
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let dim = lp.common.lv.dim().id();
        match lp.common.pl.player.as_ref() {
            Some(p) => {
                let chunk = (
                    (p.position.x.floor() as i32) >> 4,
                    (p.position.z.floor() as i32) >> 4,
                );
                let spectator = self.common.spectator(&lp.common);
                host.hub.sync_local_seat(dim, chunk, spectator);
            }
            None => host.hub.clear_local_seat_in(dim),
        }
    }
    /// `ServerLevel.startTickingChunk`: a loaded chunk's saved ticks are
    /// scheduled from the game time at which it becomes a ticking chunk
    /// (block ticking, with its neighbours loaded). Chunks become ticking
    /// between ticks in vanilla: before this tick's clock advanced.
    pub fn start_ticking_chunks(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        let world = &lp.common.lv.world;
        let started = lp
            .lv
            .tick_chunks
            .start_ticking(|(x, z)| levels.loaded_ticking(x, z) && ticking_chunk(world, x, z));
        let time = self.common.level_data.game_time - 1;
        for (x, z) in started {
            let pos = sunrise_core::position::ChunkPos::new(x, z);
            lp.common.lv.block_ticks.blocks.unpack_chunk(pos, time);
            lp.common.lv.block_ticks.fluids.unpack_chunk(pos, time);
        }
    }
    /// Copy the live player and world state into the `Level` that gets saved.
    pub(in crate::game) fn sync_world_level_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        // Level.write saves the game rules (game_rules.dat) with the rest.
        self.common.level.game_rules = self.common.ui.rules.by_name();
        // PrimaryLevelData.setDifficulty: /difficulty and the options button change it.
        self.common.level.difficulty = sunrise_sim::world_options::DIFFICULTIES
            [usize::from(self.common.ui.difficulty) & 3]
            .into();
        self.common.level.time = self.common.level_data.game_time;
        self.common.level.weather = self.common.level_data.weather;
        self.write_level_dat_clocks(lp);
    }

    /// Writes the singleplayer owner's own file from `level`; a bound world publishes it through the K11.O `RootVehicle` builder.
    pub(in crate::game) fn write_owner_player_with_root_vehicle_handoff(
        &mut self,
    ) -> std::result::Result<(), String> {
        let root = self
            .server
            .session
            .0
            .root()
            .map_err(|closed| closed.to_string())?;
        sunrise_sim::lan::playerdata::write_owner(
            root,
            &mut self.common.level,
            self.common.res.items(),
        )
        .map_err(|error| error.to_string())
    }

    /// `ServerPlayer.saveParentVehicle` of `body`'s sole-player ride in this level: `Attach` always, `Entity` unless the root is transient.
    pub(in crate::game) fn ride_root_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: sunrise_sim::lan::player_record::PlayerBody,
    ) -> Option<(sunrise_core::nbt::Tag, [i32; 4])> {
        let mut saved =
            crate::game::server_side::entity_io::save_root_vehicle_for_logout(self, lp, body)?;
        let store = &lp.common.lv.store;
        let root_transient = store
            .riding()
            .root_of(sunrise_sim::store::occupant::ServerOccupant::Player(body))
            .entity_key()
            .is_some_and(|key| {
                sunrise_gameplay_common::game::resident_memory::is_transient(store, key)
            });
        if root_transient {
            saved.entity = None;
        }
        let attach = saved.attach_uuid;
        let tag = sunrise_sim::lan::playerdata::build_root_vehicle_tag(attach, saved.entity);
        Some((tag, attach))
    }

    /// Projects live Fire as the low 16 bits in a signed short, as in `Entity.saveWithoutId`.
    pub fn sync_level(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.sync_world_level_data(lp);
        let view = sunrise_sim::lan::BodyRef::new(&lp.common.pl.player);
        self.common.level.player_impulse_grace = view.impulse_grace();
        self.common.level.player_fall_particles = view.fall_particles();
        // A server has no player of its own; the entry of `guest_turn` puts one in
        // `self.player` only while a command reads it.
        if lp.common.pl.player.is_none() && self.common.options.dedicated.is_some() {
            return;
        }
        self.common.level.selected_slot = lp.common.pl.selected as i32;
        let mode = self.common.mode_id(&lp.common);
        // The vehicle the player rides (`ServerPlayer.saveParentVehicle`).
        let vehicle = self
            .server_acting_vehicle_id(lp)
            .and_then(|_| self.server_acting_body(lp))
            .and_then(|body| self.ride_root_vehicle(lp, body));
        // In-frame singleplayer is gone; server players save through guest records.
        let level = &mut self.common.level;
        level.creative = lp.common.pl.creative;
        level.game_mode = mode;
        level.previous_game_mode = lp.common.pl.previous_mode.map(mod_api::GameMode::id);
        // With no legacy point of the player's own, `Level.spawn` stays the world spawn.
        level.spawn = lp
            .pl
            .respawn
            .legacy_saved()
            .or(level.world_spawn.map(|w| w.map(f64::from)));
        level.respawn_elsewhere = lp.pl.respawn.to_saved();
        level.recipe_book.clone_from(&lp.pl.data.recipe_book);
        level.last_death.clone_from(&lp.pl.data.last_death);
        level.xp_seed = lp.pl.data.xp_seed;
        level.player_extra.clone_from(&lp.pl.data.persistent);
        level.rotation = [lp.common.pl.yaw, lp.common.pl.pitch];
        level.xp_level = lp.common.pl.experience.level;
        level.xp_progress = lp.common.pl.experience.progress;
        level.xp_total = lp.common.pl.experience.total;
        level.player_score = lp.common.pl.player_score;
        level.root_vehicle = vehicle
            .as_ref()
            .map(|(_, attach)| *attach)
            .or(self.server.pending_vehicle);
        // The ride's tree, or none once the file's own came back.
        if let Some((tag, _)) = vehicle {
            let extra = level
                .player_extra
                .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
            if let sunrise_core::nbt::Tag::Compound(map) = extra {
                map.insert("RootVehicle".into(), tag);
            }
        }
        if let Some(p) = lp.common.pl.player.as_ref() {
            // A pending Bodyless is what the body becomes at settle, so the save reads it.
            let view = sunrise_sim::lan::BodyRef::new(&lp.common.pl.player);
            level.position = Some(view.position());
            level.health = view.health();
            level.absorption = p.health.absorption();
            let extra = level
                .player_extra
                .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
            if let sunrise_core::nbt::Tag::Compound(map) = extra {
                map.insert(
                    "Fire".into(),
                    sunrise_core::nbt::Tag::Short(p.fire_ticks as i16),
                );
                map.insert("Air".into(), sunrise_core::nbt::Tag::Short(p.air as i16));
                // Entity.saveWithoutId: the `Invulnerable` flag always, its
                // `invulnerable_time` window only while open, like a mob's
                // save (#916).
                map.insert(
                    "Invulnerable".into(),
                    sunrise_core::nbt::Tag::Byte(i8::from(p.health.permanently_invulnerable)),
                );
                if p.health.invulnerable_time > 0 {
                    map.insert(
                        "invulnerable_time".into(),
                        sunrise_core::nbt::Tag::Int(p.health.invulnerable_time),
                    );
                } else {
                    map.remove_str("invulnerable_time");
                }
                // LivingEntity.addAdditionalSaveData: AttributeMap.pack.
                map.insert("attributes".into(), p.saved_attributes());
            }
            level.fall_distance = p.fall_distance;

            level.food = view.food();
            level.saturation = view.saturation();
            level.flying = p.flying;
        }
        level.inventory = lp
            .common
            .pl
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                s.as_ref()
                    .map(|s| (i as u8, s.item.to_string(), s.count, s.damage))
            })
            .collect();
        level.inventory_components = lp
            .common
            .pl
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i as u8, s.as_ref()?.extra.clone()?)))
            .collect();
        if let Some(s) = &lp.common.pl.offhand {
            level
                .inventory
                .push((150, s.item.to_string(), s.count, s.damage));
            if let Some(extra) = s.extra.clone() {
                level.inventory_components.insert(150, extra);
            }
        }
        for (equipment_slot, s) in lp.common.pl.equipment.iter().enumerate() {
            if let (Some(s), Some(slot)) = (s, sunrise_sim::save::saved_slot(equipment_slot)) {
                level
                    .inventory
                    .push((slot, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(slot, extra);
                }
            }
        }
        // Vanilla stores armor in slots 100 (feet) to 103 (head).
        for (i, s) in lp.common.pl.armor.iter().enumerate() {
            if let Some(s) = s {
                level
                    .inventory
                    .push((103 - i as u8, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(103 - i as u8, extra);
                }
            }
        }
        level.dimension = lp.common.lv.dim().id().to_owned();
        level.ender_items = lp.pl.ender_items.clone();
        level.active_effects = lp.common.pl.potion_effects.saved();
    }
    /// A translated message for the player the game acts for: `overlay` is
    /// `sendOverlayMessage` (the action bar), else `sendSystemMessage` (chat).
    /// A guest gets a packet, so its own client translates it.
    pub(in crate::game::server_side) fn tell_sleeper(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: &str,
        _fallback: &str,
        overlay: bool,
    ) {
        assert!(
            self.is_logical_server(),
            "tell_sleeper called on Client role"
        );
        if overlay {
            self.server_send_overlay_message(
                lp,
                sunrise_game_data::text::Text::translate(key, &[]),
            );
        } else {
            self.server_system_message(lp, sunrise_game_data::text::Text::translate(key, &[]));
        }
    }
    pub fn tick_mining(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        if lp.pl.destroy_delay > 0 {
            lp.pl.destroy_delay -= 1;
        }
        if !self.server_acting_attack(lp) {
            lp.common.pl.mining = None;
            return Ok(());
        }
        let Some(hit) = self.pick(lp) else {
            lp.common.pl.mining = None;
            return Ok(());
        };
        // Player.blockActionRestricted: spectators, and adventure players
        // without a matching can_break item.
        if self.block_action_restricted(lp, hit.pos)
            || !self
                .common
                .res
                .items()
                .can_destroy_block(self.common.held(&lp.common), lp.common.pl.creative)
        {
            lp.common.pl.mining = None;
            return Ok(());
        }
        // A guest's creative destruction is decided at START
        // (`ServerPlayerGameMode.handleBlockBreakAction`): `ServerPlayerGameMode.tick` only
        // advances an already-begun dig's feedback, whatever the mode, so a guest who turned
        // creative mid-dig breaks nothing here (#7119).
        if lp.pl.destroy_delay > 0 {
            return Ok(());
        }
        if lp
            .common
            .pl
            .mining
            .as_ref()
            .is_none_or(|m| m.pos != hit.pos)
        {
            self.attack_block(lp, hit.pos)?;
            lp.common.pl.mining = Some(Mining {
                pos: hit.pos,
                progress: 0.0,
                per_tick: 0.0,
                ticks: 0,
            });
        }
        let state = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        let progress = self.destroy_progress(lp, hit.pos);
        if progress == 0.0 && self.common.res.facts().get(state).hardness < 0.0 {
            // The server still counts its destroy ticks on an unbreakable block.
            let m = lp.common.pl.mining.as_mut().ok_or("mining")?;
            m.per_tick = 0.0;
            m.ticks += 1;
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(lp, pos, hit.face, ticks);
            return Ok(());
        }
        self.swing_arm(lp);
        let m = lp.common.pl.mining.as_mut().ok_or("mining")?;
        m.per_tick = progress;
        m.progress += progress;
        m.ticks += 1;
        // An instant break at START sends no destroy events.
        if m.progress < 1.0 || m.ticks > 1 {
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(lp, pos, hit.face, ticks);
        }
        // ServerPlayerGameMode breaks a player's block at once only when START saw it instant
        // (its insta-mine); otherwise it waits for the client's STOP_DESTROY_BLOCK
        // (`guest_stop_digging`), never breaking it on its own count. The tick only advances
        // feedback: a tool or block that becomes instant after START must not break the block
        // out of reach, nor take it from under the player's crack before the player's client
        // predicts the break.
        Ok(())
    }
    pub fn tick_sleep(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        lp.common.pl.sleep_timer =
            tick_sleep_timer(lp.common.pl.sleep_timer, lp.common.pl.sleeping.is_some());
        if let Some(head) = lp.common.pl.sleeping {
            // LivingEntity.tick's checkBedExists: a sleeper whose bed is
            // gone gets up.
            let bed = lp.common.lv.world.block(head[0], head[1], head[2]);
            let bed_gone = !self.common.res.facts().get(bed).name.ends_with("_bed");
            // Vanilla has no Shift wake-up: the chat screen's capitals must
            // not get the sleeper up.
            let wake_immediately = bed_gone
                || lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_none_or(|p| p.health.dead_or_dying());
            if wake_immediately || self.server_acting_sneak(lp) {
                self.wake_up(lp, wake_immediately, true);
                return;
            }
            // setPosToBed: the bed's top (`getSleepHeight`) and 0.125 above
            // it. A sleeper whose bed no longer gives a shape to lie on stays
            // where it is: vanilla only ever places a sleeper when it starts.
            let at = self.sleeping_position(lp, head);
            if let (Some(p), Some(at)) = (lp.common.pl.player.as_mut(), at) {
                p.position = at;
                p.velocity = Vec3::ZERO;
                p.pitch = 0.0;
            }
            // LivingEntity.tick: a sleeper's xRot is 0.
            lp.common.pl.pitch = 0.0;
            self.sync_local_player_ticket_seat(lp);
        }
        // ServerLevel.tick: once enough of the players have slept 100 ticks,
        // skip to morning if `advance_time` is on, wake everyone, and
        // resetWeatherCycle if `advance_weather` is on and it is raining.
        if self.sleep_skips_night(lp) {
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_TIME)
            {
                self.finish_sleep_clock(lp);
            }
            // Level.isRaining: the rain level is above 0.2.
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_WEATHER)
                && self.weather_levels(lp, 1.0).0 > 0.2
            {
                let weather = &mut self.common.level_data.weather;
                weather.raining = false;
                weather.thundering = false;
                weather.rain_time = 0;
                weather.thunder_time = 0;
            }
            if lp.common.pl.sleeping.is_some() {
                self.wake_up(lp, false, false);
            }
            self.wake_guests(lp);
            // SleepStatus.removeAllSleepers: waking everyone is not announced.
            self.server.sleep_seen.1 = 0;
        }
    }
    /// ServerPlayer.startSleepInBed: in reach, not obstructed, night or thunder,
    /// and (outside creative) no monsters within 8 blocks; the bed becomes the
    /// respawn point either way.
    pub fn try_sleep(&mut self, lp: &mut crate::game::server_side::ServerTurn, pos: [i32; 3]) {
        if self.fake_blocks(lp, mod_api::FakeEffect::Sleep) {
            return;
        }
        let Some((position, yaw)) = lp.common.pl.player.as_ref().map(|p| (p.position, p.yaw))
        else {
            return;
        };
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let props = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .map(|s| s.properties.clone())
            .unwrap_or_default();
        // The head and the foot: the block faces from the foot to the head.
        let d = facing_offset(props.get("facing").map_or("north", String::as_str));
        let (head, foot) = if props.get("part").map(String::as_str) == Some("foot") {
            ([pos[0] + d[0], pos[1], pos[2] + d[2]], pos)
        } else {
            (pos, [pos[0] - d[0], pos[1], pos[2] - d[2]])
        };
        // AbstractBedBlock.useWithoutItem: in an occupied bed a villager
        // asleep there is woken (kickVillagerOutOfBed), else someone else
        // sleeps in it; the player stays up either way.
        let head_state = lp.common.lv.world.block(head[0], head[1], head[2]);
        let occupied = self
            .common
            .pack
            .assets
            .registry
            .state(head_state)
            .is_some_and(|s| s.properties.get("occupied").is_some_and(|v| v == "true"));
        if occupied {
            if !self.kick_villager_out_of_bed(lp, head) {
                self.tell_sleeper(
                    lp,
                    "block.minecraft.bed.occupied",
                    "This bed is occupied",
                    true,
                );
            }
            return;
        }
        // ServerPlayer.bedInRange / isReachableBedBlock: within 3 blocks
        // sideways and 2 vertically of the head or the foot.
        let reachable = |bed: [i32; 3]| {
            (position.x - f64::from(bed[0]) - 0.5).abs() <= 3.0
                && (position.y - f64::from(bed[1])).abs() <= 2.0
                && (position.z - f64::from(bed[2]) - 0.5).abs() <= 3.0
        };
        let mut problem: Option<&'static str> = if !reachable(head) && !reachable(foot) {
            Some("too_far_away")
        } else {
            None
        };
        // ServerPlayer.bedBlocked: Player.freeAt (not suffocating) for the
        // blocks above the head and the foot, as `in_wall` reads suffocating.
        let blocked = problem.is_none()
            && [head, foot].iter().any(|bed| {
                let f = self.common.res.facts().get(lp.common.lv.world.block(
                    bed[0],
                    bed[1] + 1,
                    bed[2],
                ));
                f.full_collision && f.solid_render
            });
        if blocked {
            problem = Some("obstructed");
        }
        // In reach (bedInRange), day or night: setRespawnPosition(
        // RespawnConfig(the head, the player's yaw), not forced). It replaces
        // an anchor or a spawnpoint; respawning checks the bed is still there
        // and finds where to stand up (findRespawnAndUseSpawnBlock).
        // Straw beds never set it (`straw_bed_rule`).
        if problem.is_none() && self.bed_sets_spawn(lp, state) {
            let config =
                respawn_anchor::RespawnConfig::wrapped(lp.common.lv.dim(), head, yaw, false);
            // ServerPlayer.setRespawnPosition: the chat message only when the
            // point moved (`isSamePosition`).
            let moved = lp
                .pl
                .respawn
                .live()
                .is_none_or(|c| (c.dim, c.pos) != (config.dim, config.pos));
            // `canSetSpawn` calls the setter every time, the same bed too (it
            // refreshes the angle).
            let cancel = self.spawn_point_change(lp, lp.common.lv.dim(), Some(head), false);
            if !cancel {
                lp.pl.respawn.set_live(Some(config));
                if moved {
                    self.tell_sleeper(lp, "block.minecraft.set_spawn", "Respawn point set", false);
                }
            }
        }
        if problem.is_none() && !self.bed_can_sleep_now(lp) {
            problem = Some("not_possible_now");
        }
        // Creative players skip the monster check (`!this.isCreative()`).
        if problem.is_none()
            && !lp.common.pl.creative
            && lp.common.lv.bodies.mobs.iter().any(|(key, m)| {
                // `Monster.class` entities that `isPreventingPlayerRest`: a zombified piglin only while angry.
                let Some(at) = lp.common.lv.store.base(key).map(|base| base.position()) else {
                    return false;
                };
                sunrise_sim::mobs::ai::is_monster(m.species())
                    && (m.species() != sunrise_sim::mobs::Species::ZombifiedPiglin
                        || (m.extra.anger > 0 && m.ai.target.is_some()))
                    && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .is_some_and(|s| s.alive())
                    && (at.x - position.x).abs() < 8.0
                    && (at.y - position.y).abs() < 5.0
                    && (at.z - position.z).abs() < 8.0
            })
        {
            problem = Some("not_safe");
        }
        // NeoForge's CanPlayerSleepEvent: a mod may clear or replace the
        // problem vanilla found, or add one.
        let mut problem = problem.map(str::to_owned);
        if let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            self.native_can_player_sleep(lp, player, &name, head, &mut problem);
        }
        if let Some(problem) = problem {
            match problem.as_str() {
                "too_far_away" => self.tell_sleeper(
                    lp,
                    "block.minecraft.bed.too_far_away",
                    "You may not rest now; the bed is too far away",
                    true,
                ),
                "obstructed" => self.tell_sleeper(
                    lp,
                    "block.minecraft.bed.obstructed",
                    "This bed is obstructed",
                    true,
                ),
                "not_safe" => self.tell_sleeper(
                    lp,
                    "block.minecraft.bed.not_safe",
                    "You may not rest now; there are monsters nearby",
                    true,
                ),
                "not_possible_now" => self.tell_sleeper(
                    lp,
                    "block.minecraft.bed.no_sleep",
                    "You can sleep only at night or during thunderstorms",
                    true,
                ),
                // `other_problem` and any name a mod invents: refused without a message.
                _ => {}
            }
            return;
        }
        // ServerPlayer.startSleepInBed: a percentage above 100 cannot skip the night.
        if self
            .common
            .ui
            .rules
            .int_at(sunrise_game_data::gamerules::vanilla::PLAYERS_SLEEPING_PERCENTAGE)
            > 100
        {
            self.tell_sleeper(
                lp,
                "sleep.not_possible",
                "No amount of rest can pass this night",
                true,
            );
        }
        if let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            let mut cancel = false;
            self.native_player_bed_enter(lp, player, &name, head, &mut cancel);
            if cancel {
                return;
            }
        }
        if self.lie_in_bed(lp, head) {
            let bed = lp.common.lv.world.block(head[0], head[1], head[2]);
            self.award_custom_stat(lp, self.slept_in_bed_stat(bed), 1);
            self.trigger_player(lp, "minecraft:slept_in_bed");
            lp.common
                .pl
                .stats
                .reset("custom", "minecraft:time_since_rest");
        }
    }
    pub fn use_block_transformer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        hit: &Hit,
    ) -> Result<bool> {
        let pos = hit.pos;
        let face = hit.face;
        let mut random = lp.common.lv.world.random.get().clone();
        let candidate = self.block_transform_with_random(
            lp,
            stack,
            hit,
            self.server_acting_sneak(lp),
            &mut random,
        );
        *lp.common.lv.world.random.get_mut() = random;
        let Some((new, sound, loot, damage, particle, kind)) = candidate else {
            return Ok(false);
        };
        // BlockTransformer.transformBlock: neighbor-shaped result is computed before action effects.
        let new = if kind.update_from_neighbors {
            let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
            self.with_level(lp, |b, level, ticks| {
                b.update_from_neighbour_shapes(level, ticks, at, new)
            })
        } else {
            new
        };
        // BlockTransformer.transformBlock: ITEM_USED_ON_BLOCK before the swap.
        self.trigger_block(lp, "minecraft:item_used_on_block", pos, stack);
        if let Some(table) = loot {
            let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            let actor = self.acting_loot_facts(lp);
            for drop in self.interact_loot_at(lp, &table, pos, state, actor, Some(stack)) {
                if kind.drop_strategy == "clicked_face" {
                    self.pop_resource_from_face(lp, pos, face, drop);
                } else {
                    self.pop_resource(lp, pos, drop);
                }
            }
        }
        // BlockTransformer.transformBlock: apply consumption or wear (with the acting hand's
        // equipment slot) after loot and before `setBlock`, branching on effective `isStackable`.
        let items = self
            .common
            .server_items
            .as_deref()
            .unwrap_or_else(|| self.common.res.items());
        let info = items.get(&stack.item);
        let is_damageable = items.stack_max_damage(stack) > 0;
        let is_stackable = stack.effective_max_stack_size(info).unwrap_or(1) > 1
            && (!is_damageable || stack.damage == 0);
        if is_stackable {
            if kind.consume_on_use {
                self.consume_held(lp);
            }
        } else if damage > 0 {
            let break_slot = match self.common.hand {
                mod_api::Hand::Main => sunrise_core::equipment_slot::EquipmentSlot::MainHand,
                mod_api::Hand::Off => sunrise_core::equipment_slot::EquipmentSlot::OffHand,
            };
            self.damage_held_in_slot(lp, damage, break_slot);
        }
        let old = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        self.level_set(lp, pos, new)?;
        // BlockTransformer.TransformParticle.send.
        self.transform_particle(lp, &particle, pos);
        // `Level.playSound(player, ...)`: the actor's client already played
        // the strip/scrape/till sound in `predict_item_on_block` (#4681).
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        if self.server.players.actor_conn().is_some() {
            lp.pl.out.player_sounds.push((sound.clone(), at, 1.0, 1.0));
        } else {
            self.server_play_sound(&sound, at, 1.0, 1.0);
        }
        // ItemStack.useOn: a use that acted counts as one of the item.
        self.award_stat(lp, "used", &stack.item, 1);
        self.post_block_game_event(
            lp,
            "minecraft:block_change",
            pos,
            self.sculk_actor(),
            Some(new),
        );
        if kind.transform_type == "copper_chest" {
            self.transform_copper_chest_neighbour(lp, pos, old, &particle);
        }
        Ok(true)
    }
    /// Block tool use: distinguish success, failure and fall-through for hand feedback.
    pub(in crate::game::server_side) fn use_tool(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        allow_block_actions: bool,
    ) -> Result<sunrise_sim::first_person_sim::UseResult> {
        use sunrise_sim::first_person_sim::UseResult;
        let item = stack.item.trim_start_matches("minecraft:").to_owned();
        let at = |p: [i32; 3]| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]
        };
        // BucketItem has no useOn: a guest's UseItemOn leaves it to UseItem.
        let bucket = sunrise_items::items::bucket_contents(&stack.item);
        if matches!(self.server.guest_use, Some(GuestUse::OnBlock { .. }))
            && (item == "bucket" || bucket.is_some())
        {
            return Ok(UseResult::Pass);
        }
        if item == "bucket" {
            let Some(hit) = self.bucket_hit(lp) else {
                return Ok(UseResult::Pass);
            };
            // `BucketItem.use`: `level.mayInteract` and `mayUseItemAt`.
            if self.bucket_use_refused(lp, hit.pos) {
                return Ok(UseResult::Fail);
            }
            let mut canceled = false;
            self.native_fill_bucket(lp, stack, hit.pos, &mut canceled);
            if canceled {
                return Ok(UseResult::Fail);
            }
            if self.common.is_powder_snow(&lp.common, hit.pos) {
                self.pick_up_powder_snow(lp, hit.pos)?;
                return Ok(UseResult::Success { swing: true });
            }
            // `BucketPickup.pickupBlock`: a fluid source, a waterlogged block
            // or powder snow. A block that gives nothing fails the click.
            let pos = BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
            let creative = lp.common.pl.creative;
            let Some(filled) = self.with_level(lp, |b, level, ticks| {
                b.bucket_pickup(level, ticks, pos, creative)
            }) else {
                return Ok(UseResult::Fail);
            };
            self.server_process_level_events(lp)?;
            // `player.awardStat(Stats.ITEM_USED.get(this))`,
            // `getPickupSound` and `level.gameEvent(player, FLUID_PICKUP)`.
            self.award_stat(lp, "used", "minecraft:bucket", 1);
            let sound = if filled == "minecraft:lava_bucket" {
                "minecraft:item.bucket.fill_lava"
            } else {
                "minecraft:item.bucket.fill"
            };
            self.server_play_sound(sound, at(hit.pos), 1.0, 1.0);
            self.post_block_game_event(
                lp,
                "minecraft:fluid_pickup",
                hit.pos,
                Some(sunrise_sim::mobs::Who::Player),
                None,
            );
            let filled = ItemStack::new(filled, 1);
            self.filled_result(lp, filled.clone());
            self.trigger_item(lp, "minecraft:filled_bucket", &filled);
            return Ok(UseResult::Success { swing: true });
        }
        // BucketItem.use has its own ray, even when the crosshair hits an entity.
        if !allow_block_actions && bucket.is_none() {
            return Ok(UseResult::Pass);
        }
        let hit = if bucket.is_some() {
            self.item_pick(lp)
        } else {
            self.pick(lp)
        };
        let Some(hit) = hit else {
            return Ok(UseResult::Pass);
        };
        let clicked = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        if let Some((content, sound, mob)) = bucket {
            if self.bucket_use_refused(lp, hit.pos) {
                return Ok(UseResult::Fail);
            }
            let target = self.bucket_target(lp, content, &hit);
            // `mayUseItemAt(blockPos2)`: a block that refuses the fluid passes
            // it to the block beside, so a mod hears that block too (powder
            // snow places like a block and never goes there).
            let beside_too = content != BucketContent::Powder && hit.beside() != target;
            if self.bucket_empty_cancelled(lp, stack, target)
                || beside_too && self.bucket_empty_cancelled(lp, stack, hit.beside())
            {
                return Ok(UseResult::Fail);
            }
            if let Some(result) = self.player_empty_contents(lp, stack, target, &hit) {
                return Ok(result);
            }
            let pos = BlockPos::new(target[0], target[1], target[2]);
            let [x, y, z] = hit.beside();
            let beside = Some(BlockPos::new(x, y, z));
            // `Player.isShiftKeyDown`: a block that refuses the fluid (any
            // non-air block under Shift) passes it to the block beside, where
            // Shift no longer counts.
            let sneaking = self.server_acting_sneak(lp);
            let emptied = self.empty_player_bucket(lp, pos, beside, content, sound, sneaking);
            self.server_process_level_events(lp)?;
            let Some(emptied) = emptied else {
                return Ok(UseResult::Fail);
            };
            if self.dimension_type(lp).water_evaporates && content.is_water() {
                self.evaporation_smoke(lp, [emptied.x, emptied.y, emptied.z]);
            }
            // `BucketItem.emptyContents` uses `playSound(player, …)`: the
            // actor's client already played the empty / evaporate sound from
            // its DryLevel prediction (#4684).
            self.keep_guest_bucket_sounds(lp, sound);
            if let Some(kind) = mob {
                if let Some(id) =
                    self.spawn_mob_at(lp, kind, (target[0], target[1], target[2]), true)
                {
                    self.mob_placed(lp, id, stack)?;
                }
                self.post_block_game_event(
                    lp,
                    "minecraft:entity_place",
                    target,
                    self.sculk_actor(),
                    None,
                );
            }
            self.trigger_block(lp, "minecraft:placed_block", target, stack);
            self.bucket_emptied(lp, &stack.item);
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(lp, hit.pos) && self.use_block_transformer(lp, stack, &hit)? {
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(lp, hit.pos) && item == "honeycomb" {
            let registry = self.common.pack.assets.registry;
            let old = registry.state(clicked);
            if let Some(state) = self.common.honeycomb_waxed(clicked) {
                let other = old.and_then(|old| {
                    sunrise_gameplay_common::chests::chest_connected_pos(old, hit.pos)
                });
                // HoneycombItem.useOn: ITEM_USED_ON_BLOCK before the swap.
                self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, stack);
                self.level_set(lp, hit.pos, state)?;
                let source = self
                    .server
                    .players
                    .actor_uuid()
                    .map(sunrise_world::level::LevelEventPlayer);
                self.level_event_from(lp, source, 3003, hit.pos, 0);
                self.wax_on_sound(lp, at(hit.pos));
                // HoneycombItem.useOn's game event, and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    lp,
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    Some(state),
                );
                // A double chest's other half: its game event and particles, and
                // a second sound from the clicked block.
                if let Some(other) = other {
                    let now = lp.common.lv.world.block(other[0], other[1], other[2]);
                    self.post_block_game_event(
                        lp,
                        "minecraft:block_change",
                        other,
                        self.sculk_actor(),
                        Some(now),
                    );
                    self.server_level_event_at(lp, 3003, other, 0);
                    self.wax_on_sound(lp, at(hit.pos));
                }
                self.award_stat(lp, "used", &stack.item, 1);
                if !lp.common.pl.creative {
                    self.consume_held(lp);
                }
                return Ok(UseResult::Success { swing: true });
            }
        }
        if item == "flint_and_steel" || item == "fire_charge" {
            if !self.may_build(lp) && !self.can_place_on_in_adventure(lp, hit.pos) {
                return Ok(UseResult::Fail);
            }
            if let Some(lit) = self.fire_starter_lit(lp, &hit, stack, true)? {
                self.level_set(lp, hit.pos, lit)?;
                let sound = if item == "fire_charge" {
                    "minecraft:item.firecharge.use"
                } else {
                    "minecraft:item.flintandsteel.use"
                };
                let pitch = sunrise_items::items::fire_starter_pitch(
                    item == "fire_charge",
                    lp.common.lv.world.random.get_mut(),
                );
                self.play_block_use_sound(lp, sound, at(hit.pos), pitch);
                // FlintAndSteelItem / FireChargeItem.useOn: BLOCK_CHANGE at the lit block,
                // and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    lp,
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    None,
                );
                self.award_stat(lp, "used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held(lp);
                } else {
                    self.damage_held(lp, 1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            let target = [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ];
            if self.can_place_used_fire(lp, target) {
                // With mods, the fire goes in and `BaseFireBlock.onPlace`
                // fills the frame, as vanilla's order is, so that
                // `portal_spawn` is asked once, where vanilla asks it.
                if !mod_api::__private::mods().is_empty() || !self.try_light_portal(lp, target)? {
                    self.place_used_fire(lp, target)?;
                }
                let sound = sunrise_items::items::fire_starter_sound(item == "fire_charge");
                let pitch = sunrise_items::items::fire_starter_pitch(
                    item == "fire_charge",
                    lp.common.lv.world.random.get_mut(),
                );
                self.play_block_use_sound(lp, sound, at(target), pitch);
                // BLOCK_PLACE: flint and steel names the clicked block, a fire charge the
                // fire. Then ItemStack.useOn's used statistic.
                let placed_at = if item == "fire_charge" {
                    target
                } else {
                    hit.pos
                };
                self.post_block_game_event(
                    lp,
                    "minecraft:block_place",
                    placed_at,
                    self.sculk_actor(),
                    None,
                );
                self.award_stat(lp, "used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held(lp);
                } else {
                    self.damage_held(lp, 1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            return Ok(UseResult::Fail);
        }
        Ok(UseResult::Pass)
    }
    /// `Player.stopSleepInBed`: preserve the flags of the owning wake caller.
    pub fn wake_up(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        wake_immediately: bool,
        update_level: bool,
    ) {
        // PlayerWakeUpEvent: heard at the start of stopSleepInBed, still in bed;
        // a listener may have woken the player, so the sleep is read after it.
        self.native_acting_bed_leave(lp, wake_immediately, update_level);
        let Some(head) = lp.common.pl.sleeping else {
            return;
        };
        // The active guest's live body wakes here; the hub owns its wake
        // animation and sleeping metadata, not the suspended outer actor.
        if let Some(i) = self
            .server
            .players
            .actor_conn()
            .and_then(|conn| self.guest_index(conn))
            && let Some(host) = self.server.lan.as_mut()
        {
            let level = lp.lv.hub_level();
            let mut records = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            host.hub.wake(level, i, wake_immediately, &mut records);
            // This live body applies the stand-up pose below, not the later
            // wake_woken_guests pass over stored guest bodies.
            lp.pl.woke_from = None;
        }
        lp.common.pl.sleeping = None;
        lp.common.pl.sleep_timer = if wake_immediately { 0 } else { 100 };
        let stand = self.bed_wake_pose(lp, head, lp.common.pl.yaw);
        if let Some(p) = lp.common.pl.player.as_mut() {
            if let Some((at, yaw)) = stand {
                p.position = at;
                p.velocity = Vec3::ZERO;
                p.yaw = yaw;
                p.pitch = 0.0;
                p.queue_teleport([false; 3]);
            }
            let _ = p.set_sleeping(false);
        }
        if let Some((at, yaw)) = stand {
            lp.common.pl.yaw = yaw;
            lp.common.pl.pitch = 0.0;
            if self.server.players.actor_conn().is_none() {
                self.common.previous_position = at;
            }
        }
    }
    /// `HoneycombItem.useOn`'s `Level.playSound(player, ...)`: the actor's client
    /// already played it in `predict_item_on_block`.
    pub(in crate::game::server_side) fn wax_on_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) {
        let sound = "minecraft:item.honeycomb.wax_on";
        if self.server.players.actor_conn().is_some() {
            lp.pl
                .out
                .block_sounds
                .push((sound.to_owned(), at, 1.0, 1.0));
        } else {
            self.server_play_sound(sound, at, 1.0, 1.0);
        }
    }
    pub(in crate::game) fn server_set_block_live(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
        create_entity: bool,
    ) -> bool {
        let [x, y, z] = pos;
        let at = BlockPos::new(x, y, z);
        let previous = lp.common.lv.world.block(x, y, z);
        let b = self.common.res.behaviours();
        let server_removal = flags & level_flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0
            && b.block(previous) != b.block(state)
            && !b.keeps_block_entity(previous, state)
            && (self.common.res.facts().get(previous).block_entity
                || lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .stateful_entity(previous.0)
                || lp.common.lv.world.block_entities.get(&(x, y, z)).is_some());
        if !server_removal {
            return self.with_level(lp, |b, level, ticks| {
                let changed = b.set_block(level, ticks, at, state, flags);
                if create_entity {
                    level.finish_native_block(pos, previous, state, changed);
                }
                changed
            });
        }
        self.ensure_stateful_entity_table(lp);
        let Some((write, removal, spawns, orbs)) =
            self.with_level_access(lp, false, |b, level, ticks| {
                let write = b.begin_block_write(level, ticks, at, state, flags)?;
                let spawn_start = level.spill.spawns.len();
                let orb_start = level.spill.orbs.len();
                let removal = if server_removal {
                    write
                        .effectful_removal()
                        .map(|old| level.pre_remove_entity(at, old, true))
                } else {
                    None
                };
                let spawns = level.spill.spawns.split_off(spawn_start);
                let orbs = level.spill.orbs.split_off(orb_start);
                Some((write, removal, spawns, orbs))
            })
        else {
            return false;
        };
        self.publish_removal_spawns(lp, spawns, orbs);
        self.with_level(lp, |b, level, ticks| {
            let removal_updates =
                removal.map(|removal| level.finish_remove_entity(at, previous, removal));
            let changed =
                b.finish_block_write(level, ticks, write, removal_updates, |level, at, state| {
                    level.ensure_block_entity(at, state)
                });
            if create_entity {
                level.finish_native_block(pos, previous, state, changed);
            }
            changed
        })
    }
}

/// Which snapshot inputs [`crate::game::ServerGame::with_level_access_mode`] populates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum LevelAccessMode {
    Full,
    PlacementPreview,
    ScheduledControl,
}

impl crate::game::ServerGame<'_> {
    /// Run vanilla block behaviour under `mode`, keeping stateful table priming and effect drains.
    pub(in crate::game) fn with_level_mode<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mode: LevelAccessMode,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.ensure_stateful_entity_table(lp);
        let result = self.with_level_access_mode(lp, mode, f);
        self.server_after_with_level(lp);
        result
    }

    pub(in crate::game) fn with_level_access<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        placement_preview: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        let mode = if placement_preview {
            LevelAccessMode::PlacementPreview
        } else {
            LevelAccessMode::Full
        };
        self.with_level_access_mode(lp, mode, f)
    }

    fn fill_level_access_scratch(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mode: LevelAccessMode,
        scratch: &mut crate::game::server_side::LevelAccessScratch,
    ) -> (Option<([f64; 3], [f64; 3])>, Option<PlayerCollision>, bool) {
        scratch.clear();
        match mode {
            LevelAccessMode::PlacementPreview | LevelAccessMode::ScheduledControl => {
                (None, None, false)
            }
            LevelAccessMode::Full => {
                // Spectators ignore block triggers (Entity.isIgnoringBlockTriggers).
                let spectator = self.common.spectator(&lp.common);
                let player_box = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .filter(|_| !spectator)
                    .map(|p| {
                        let w = f64::from(p.dimensions.width) / 2.0;
                        (
                            [p.position.x - w, p.position.y, p.position.z - w],
                            [
                                p.position.x + w,
                                p.position.y + f64::from(p.dimensions.height),
                                p.position.z + w,
                            ],
                        )
                    });
                let player_collision =
                    lp.common
                        .pl
                        .player
                        .as_ref()
                        .filter(|_| !spectator)
                        .map(|p| {
                            let main_hand = lp
                                .common
                                .pl
                                .inventory
                                .get(lp.common.pl.selected)
                                .and_then(Option::as_ref);
                            PlayerCollision {
                                y: p.position.y,
                                descending: p.velocity.y < 0.0,
                                fall_distance: p.fall_distance,
                                main_hand_item: main_hand.map_or_else(
                                    || Arc::clone(&sunrise_gameplay_common::game::AIR_ITEM),
                                    |stack| Arc::clone(&stack.item),
                                ),
                                main_hand_count: main_hand.map_or(0, |stack| stack.count as i32),
                                leather_boots: worn_boots::leather_boots(&lp.common.pl.armor),
                            }
                        });
                let lv = &lp.common.lv;
                let at_of = |key| lv.store.base(key).map(|base| base.position());
                scratch.cart_boxes.extend(
                    lv.bodies
                        .carts
                        .iter()
                        .map(|(key, _)| key)
                        .filter_map(at_of)
                        .map(|p| {
                            (
                                [p.x - 0.49, p.y, p.z - 0.49],
                                [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                            )
                        }),
                );
                scratch.arrow_boxes.extend(
                    lv.bodies
                        .projectiles
                        .iter()
                        .filter(|(_, p)| p.arrow.is_some())
                        .map(|(key, _)| key)
                        .chain(lv.bodies.tridents.iter().map(|(key, _)| key))
                        .filter_map(at_of)
                        .map(|at| {
                            let b = sunrise_sim::entities::arrows::arrow_bounds(at);
                            (b.min_position().components(), b.max_position().components())
                        }),
                );
                self.lan_block_trigger_boxes_into(lp, &mut scratch.guest_boxes);
                let has_building_boxes = self.server.players.actor_conn().is_some();
                if has_building_boxes {
                    scratch.building_player_boxes.extend(
                        self.building_boxes(lp.common.lv.dim()).map(|b| {
                            (b.min_position().components(), b.max_position().components())
                        }),
                    );
                }
                let records = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                scratch.fire_players.extend(
                    lp.common
                        .pl
                        .player
                        .iter()
                        .filter(|_| !spectator)
                        .map(|p| [p.position.x, p.position.y, p.position.z])
                        .chain(self.server.lan.iter().flat_map(|h| {
                            let hub_level = lp.lv.hub_level();
                            h.hub
                                .guests
                                .simulation_iter()
                                .filter(move |g| h.hub.here(hub_level, g))
                                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                                .filter(|g| !g.spectator())
                                .map(|g| g.position())
                        })),
                );
                scratch.trigger_hooks.extend(self.acting_hook_trigger(lp));
                self.lan_hook_triggers(lp, &mut scratch.trigger_hooks);
                // EntityType.LIGHTNING_BOLT: 0 x 0.
                scratch.trigger_extras.extend(
                    lp.common
                        .lv
                        .bodies
                        .bolts
                        .iter()
                        .map(|(key, _)| key)
                        .filter_map(|key| lp.common.lv.store.base(key))
                        .map(|base| Aabb::new(base.position(), base.position())),
                );
                // ContainerOpenersCounter: local and guest open menus plus double-chest halves.
                for key in lp
                    .common
                    .pl
                    .container
                    .into_iter()
                    .filter(|_| !spectator)
                    .chain(
                        self.server
                            .lan
                            .iter()
                            .flat_map(|h| {
                                let hub_level = lp.lv.hub_level();
                                h.hub
                                    .guests
                                    .simulation_iter()
                                    .filter(move |g| h.hub.here(hub_level, g))
                                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                                    .filter(|g| !g.spectator())
                            })
                            .filter_map(|g| g.menu.as_ref().and_then(|m| m.pos)),
                    )
                {
                    scratch.open_containers.push(key);
                    if let Some(other) = self.common.chest_other_half(&lp.common, key) {
                        scratch.open_containers.push(other);
                    }
                }
                // CopperGolem.hasContainerOpen: the chest a golem opened, and its other half.
                for &key in lp.common.lv.world.chest_openers.keys() {
                    scratch.golem_chests.push(key);
                    scratch
                        .golem_chests
                        .extend(self.common.chest_other_half(&lp.common, key));
                }
                (player_box, player_collision, has_building_boxes)
            }
        }
    }

    pub(in crate::game) fn with_level_access_mode<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mode: LevelAccessMode,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        let darken = self.sky_darken(lp);
        let (rain, thunder) = self.weather_levels(lp, 1.0);
        let mut scratch = std::mem::take(&mut self.server.level_access_scratch);
        let (player_box, player_collision, has_building_boxes) =
            self.fill_level_access_scratch(lp, mode, &mut scratch);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let dimension = lp.common.lv.dim().level();
            let rules = self.common.level_rules();
            let native_authoritative = self.native_authoritative();
            let liquid_transaction_open = self.has_open_transaction();
            let environment = Self::level_environment(
                None,
                &self.common.res,
                lp.common.lv.dim().id(),
                &self.dimension_type(lp).id,
            );
            let tags_ready =
                sunrise_gameplay_common::game::tables::WorldTablesExt::native_tag_items(self)
                    .is_some();
            let items = server_world_items!(self);
            let tag_items = tags_ready.then_some(items);
            let level_dim = lp.common.lv.dim();
            let day_time = self.common.day_time(&lp.common.lv);
            let native_player_incarnation = self
                .server_acting_body(lp)
                .and_then(|body| mod_api::Incarnation::new(body.guard.get()));
            let attachment_decode_context = self.attachment_codec_context(lp);
            let mut level = GameLevel {
                cake_probe: false,
                cake_requested: std::cell::Cell::new(false),
                cake_answer: None,
                api_level: if native_authoritative {
                    self.level(lp, level_dim.id())
                } else {
                    self.native_client_level()
                },
                level_key: sunrise_gameplay_common::game::transactions::LevelKey::of(&lp.common.lv),
                part_state_index: self.common.attachment_indexes.get(&lp.common.lv.dim()),
                transactions: &mut self.common.transactions,
                attachment_decode_context,
                command_block_transition: None,
                positions: piston_carry_common::PositionState {
                    gateways: &mut lp.lv.anims.gateway_servers,
                    hoppers: &mut lp.lv.hoppers,
                },
                border: lp.common.lv.border.geometry(),
                redstone_experiments: self.common.level.enabled_features.redstone_experiments(),
                cart_boxes: &scratch.cart_boxes,
                arrow_boxes: &scratch.arrow_boxes,
                store: LevelEntities::Server(&lp.common.lv.store),
                bodies: &mut lp.common.lv.bodies,
                trigger_hooks: &scratch.trigger_hooks,
                trigger_extras: &scratch.trigger_extras,
                world: &mut lp.common.lv.world,
                facts: self.common.res.facts(),
                tables: native_block_tables::BlockTables::new(&self.common.res, &self.common.pack)
                    .with_side_tables(
                        sunrise_gameplay_common::game::level_suffocation_of(
                            self.server.world_tables.0.as_ref(),
                            &self.common.res,
                        ),
                        items,
                    )
                    .with_tag_items(tag_items),
                collision: self.common.collision,
                events: &mut lp.common.lv.level_events,
                dimension,
                darken,
                environment,
                raining: rain > 0.2,
                thundering: thunder > 0.9,
                game_time: self.common.level_data.game_time,
                day_time,
                sculk_watched: &self.common.level_data.sculk_watched,
                enabled_features: self.common.level.enabled_features.as_arc(),
                player_box,
                guest_boxes: sunrise_gameplay_common::game::BoxSlice(&scratch.guest_boxes),
                building_player_boxes: has_building_boxes
                    .then_some(scratch.building_player_boxes.as_slice()),
                player_collision,
                biomes: world_biomes!(self.common),
                biome_keys: (self.server.serving.is_some()
                    || self.common.options.dedicated.is_some())
                .then(|| {
                    self.server
                        .world_tables
                        .0
                        .as_ref()
                        .map(|t| &*t.data_maps.biome_keys)
                })
                .flatten(),
                biome_zoom: lp.lv.streaming.biome_zoom,
                seed: self.common.level.seed,
                behaviours: self.common.res.behaviours(),
                items,
                recipes: server_world_recipes!(self),
                loot: self.server.server_loot.0.get(),
                loot_storage: self.common.score.storage.snapshot(),
                clocks: &self.common.ui.clocks,
                tag_generation: self
                    .server
                    .world_tables
                    .0
                    .as_ref()
                    .map(|t| &**t.tag_generation()),
                registry: self.common.pack.assets.registry,
                block_registries: &self.common.pack.block_registries,
                rules,
                difficulty: i32::from(self.common.ui.difficulty),
                fire_players: &scratch.fire_players,
                rand_sequences: &mut self.server.rand_sequences,
                pending: &mut self.common.pending,
                spill: &mut self.server.spill.0,
                tickets: lp.lv.chunk_ticking.tickets.levels(),
                random_tick_sections: &mut lp.lv.chunk_ticking.random_tick_sections,
                lid_openers: &mut lp.lv.lid_openers,
                open_containers: &scratch.open_containers,
                golem_chests: &scratch.golem_chests,
                client_side: false,
                native_authoritative,
                native_player: self.server.players.actor_uuid(),
                native_player_entity: self.server.players.actor_entity().map(|id| id as i32),
                native_player_incarnation,
                liquid_transaction_open,
                debug: self.server.world_debug,
                native_sounds: &mut self.server.pending_native_sounds,
                loop_context: &self.common.loop_context,
                side: server_game_side!(lp; self; level_dim),
                native_particles: &mut self.server.pending_particles,
                sound_seeds: self.server.lan.as_ref().map(|host| &host.hub),
                drop_tool: None,
                drop_entity: None,
                interacting: None,
                interacting_tool: None,
                location: location_world::LocationRefs {
                    dimension: level_dim.id(),
                    end: &lp.common.lv.end,
                    tags: advancements_common::TagSources {
                        pack_tags: self.server.world_tables.0.as_ref().map(|t| &*t.pack_tags),
                        items: server_world_items!(self),
                        mob_data: self.common.res.mob_data(),
                        damage: &self.common.health_resources.damage,
                        resources: &self.common.options.resources,
                    },
                },
                drop_breaker_at: None,
                drop_into: None,
            };
            f(
                self.common.res.behaviours(),
                &mut level,
                &mut lp.common.lv.block_ticks,
            )
        }));
        scratch.clear();
        self.server.level_access_scratch = scratch;
        // Teleports asked for inside a transaction belong to it.
        if self.has_open_transaction() && !self.server.spill.0.teleports.is_empty() {
            let teleports = std::mem::take(&mut self.server.spill.0.teleports);
            self.queue_hook_teleports(lp, teleports);
        }
        match out {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_data_bound::NativeDataBoundGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::{ModGameExt1 as _, SharedGameExt1 as _};

use sunrise_gameplay_common::game::native_hooks::block_entity_save_additional::BlockEntitySaveAdditionalGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::powder_snow::FilledResultGameExt as _;

use sunrise_gameplay_common::game::end_common::EndGameExt as _;
use sunrise_gameplay_common::game::tool_modification::ToolModificationGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    type Bits3 = [u64; 3];
    type BitsBox = (Bits3, Bits3);

    fn bits3(v: [f64; 3]) -> Bits3 {
        [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
    }

    fn bits_box(b: ([f64; 3], [f64; 3])) -> BitsBox {
        (bits3(b.0), bits3(b.1))
    }

    fn bits_aabb(a: Aabb) -> BitsBox {
        (
            bits3(a.min_position().components()),
            bits3(a.max_position().components()),
        )
    }

    #[derive(Debug, PartialEq, Eq)]
    struct LevelSnapshot {
        player_box: Option<BitsBox>,
        main_hand_air_shared: Option<bool>,
        cart_boxes: Vec<BitsBox>,
        arrow_boxes: Vec<BitsBox>,
        guest_boxes: Vec<BitsBox>,
        building_player_boxes: Option<Vec<BitsBox>>,
        fire_players: Vec<Bits3>,
        trigger_hooks: Vec<(BitsBox, bool)>,
        trigger_extras: Vec<BitsBox>,
        open_containers: Vec<(i32, i32, i32)>,
        golem_chests: Vec<(i32, i32, i32)>,
        redstone_experiments: bool,
    }

    fn capture(level: &GameLevel<'_>) -> LevelSnapshot {
        LevelSnapshot {
            player_box: level.player_box.map(bits_box),
            main_hand_air_shared: level
                .player_collision
                .as_ref()
                .map(|c| Arc::ptr_eq(&c.main_hand_item, &sunrise_gameplay_common::game::AIR_ITEM)),
            cart_boxes: level.cart_boxes.iter().copied().map(bits_box).collect(),
            arrow_boxes: level.arrow_boxes.iter().copied().map(bits_box).collect(),
            guest_boxes: level.guest_boxes.iter().copied().map(bits_box).collect(),
            building_player_boxes: level
                .building_player_boxes
                .map(|slice| slice.iter().copied().map(bits_box).collect()),
            fire_players: level.fire_players.iter().copied().map(bits3).collect(),
            trigger_hooks: level
                .trigger_hooks
                .iter()
                .map(|&(b, f)| (bits_aabb(b), f))
                .collect(),
            trigger_extras: level
                .trigger_extras
                .iter()
                .copied()
                .map(bits_aabb)
                .collect(),
            open_containers: level.open_containers.to_vec(),
            golem_chests: level.golem_chests.to_vec(),
            redstone_experiments: level.redstone_experiments,
        }
    }

    // Independent fresh-allocation oracle mirroring pre-scratch level-access inputs.
    fn fresh_oracle(
        game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        mode: LevelAccessMode,
    ) -> LevelSnapshot {
        let redstone_experiments = game.common.level.enabled_features.iter().any(|id| {
            matches!(
                id.as_str(),
                "minecraft:redstone_experiments" | "redstone_experiments"
            )
        });
        if mode != LevelAccessMode::Full {
            return LevelSnapshot {
                player_box: None,
                main_hand_air_shared: None,
                cart_boxes: Vec::new(),
                arrow_boxes: Vec::new(),
                guest_boxes: Vec::new(),
                building_player_boxes: None,
                fire_players: Vec::new(),
                trigger_hooks: Vec::new(),
                trigger_extras: Vec::new(),
                open_containers: Vec::new(),
                golem_chests: Vec::new(),
                redstone_experiments,
            };
        }
        let spectator = game.common.spectator(&lp.common);
        let player_box = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| !spectator)
            .map(|p| {
                let w = f64::from(p.dimensions.width) / 2.0;
                bits_box((
                    [p.position.x - w, p.position.y, p.position.z - w],
                    [
                        p.position.x + w,
                        p.position.y + f64::from(p.dimensions.height),
                        p.position.z + w,
                    ],
                ))
            });
        let main_hand_air_shared = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| !spectator)
            .map(|_| {
                lp.common
                    .pl
                    .inventory
                    .get(lp.common.pl.selected)
                    .and_then(Option::as_ref)
                    .is_none()
            });
        let lv = &lp.common.lv;
        let at_of = |key| lv.store.base(key).map(|base| base.position());
        let cart_boxes = lv
            .bodies
            .carts
            .iter()
            .map(|(key, _)| key)
            .filter_map(at_of)
            .map(|p| {
                bits_box((
                    [p.x - 0.49, p.y, p.z - 0.49],
                    [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                ))
            })
            .collect();
        let arrow_boxes = lv
            .bodies
            .projectiles
            .iter()
            .filter(|(_, p)| p.arrow.is_some())
            .map(|(key, _)| key)
            .chain(lv.bodies.tridents.iter().map(|(key, _)| key))
            .filter_map(at_of)
            .map(|at| bits_aabb(sunrise_sim::entities::arrows::arrow_bounds(at)))
            .collect();
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &game.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let mut guest_boxes = Vec::new();
        let mut fire_players: Vec<Bits3> = lp
            .common
            .pl
            .player
            .iter()
            .filter(|_| !spectator)
            .map(|p| bits3([p.position.x, p.position.y, p.position.z]))
            .collect();
        let mut trigger_hooks: Vec<(BitsBox, bool)> = game
            .acting_hook_trigger(lp)
            .map(|(bounds, effects)| (bits_aabb(bounds), effects))
            .into_iter()
            .collect();
        let mut open_containers = Vec::new();
        if let Some(key) = lp.common.pl.container.filter(|_| !spectator) {
            open_containers.push(key);
            if let Some(other) = game.common.chest_other_half(&lp.common, key) {
                open_containers.push(other);
            }
        }
        if let Some(h) = game.server.lan.as_ref() {
            let hub_level = lp.lv.hub_level();
            for g in h
                .hub
                .guests
                .simulation_iter()
                .filter(|g| h.hub.here(hub_level, g))
            {
                if let Some(gr) = sunrise_sim::lan::GuestRead::of(g, &records) {
                    if !gr.spectator() {
                        let [x, y, z] = gr.position();
                        fire_players.push(bits3([x, y, z]));
                        if let Some(key) = gr.menu.as_ref().and_then(|m| m.pos) {
                            open_containers.push(key);
                            if let Some(other) = game.common.chest_other_half(&lp.common, key) {
                                open_containers.push(other);
                            }
                        }
                    }
                    if gr.loaded && !gr.body.death.dead && !gr.spectator() {
                        guest_boxes.push(bits_aabb(gr.bounds()));
                        if game.server_own_profile_uuid(lp) != Some(g.uuid)
                            && let Some((bounds, effects)) = game.hook_trigger(lp, g.uuid)
                        {
                            trigger_hooks.push((bits_aabb(bounds), effects));
                        }
                    }
                }
            }
        }
        let building_player_boxes = game.server.players.actor_conn().map(|_| {
            game.building_boxes(lp.common.lv.dim())
                .map(bits_aabb)
                .collect()
        });
        let trigger_extras = lp
            .common
            .lv
            .bodies
            .bolts
            .iter()
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| bits_aabb(Aabb::new(base.position(), base.position())))
            .collect();
        let mut golem_chests = Vec::new();
        for &key in lp.common.lv.world.chest_openers.keys() {
            golem_chests.push(key);
            golem_chests.extend(game.common.chest_other_half(&lp.common, key));
        }
        LevelSnapshot {
            player_box,
            main_hand_air_shared,
            cart_boxes,
            arrow_boxes,
            guest_boxes,
            building_player_boxes,
            fire_players,
            trigger_hooks,
            trigger_extras,
            open_containers,
            golem_chests,
            redstone_experiments,
        }
    }

    fn admit_at(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, kind, at): (u32, &str, Vec3),
        bounds: Aabb,
        insert: impl FnOnce(
            &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
            sunrise_sim::store::key::EntityKey,
        ),
    ) {
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        crate::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            sunrise_sim::store::cold::ColdBase::new(),
            bounds,
            sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn with_level_mode_matches_fresh_snapshots_and_reuses_scratch() {
        use crate::game::server_side::native_guest_turn_tests::with_resident_guests;
        use sunrise_gameplay_common::game::{
            lightning_common::Bolt,
            minecarts::{CartKind, Minecart},
        };
        use sunrise_sim::{
            projectiles::{Projectile, ProjectileKind},
            thrown_trident::ThrownTrident,
        };
        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                // Populate every input list, including signed-zero coordinates, projectiles, hooks, bolts, and guests.
                let pos = Vec3::new(1.5, 64.0, -0.0);
                let body = sunrise_sim::motion::PlayerMotion::new(game.motion, pos);
                game.hold_console_body(lp, Box::new(body));
                crate::game::native_entity_refs::tests::bind_local_player(game, lp, 5, 5);
                lp.common.pl.container = Some((4, 64, 4));
                lp.common
                    .lv
                    .world
                    .chest_openers
                    .insert((6, 64, 6), (1, 0.0));
                let cart_at = Vec3::new(3.5, 64.0, -0.0);
                let cart = Minecart::new(CartKind::Rideable, cart_at);
                let bounds = cart.bounds_at(cart_at);
                admit_at(
                    game,
                    lp,
                    (1, "minecraft:minecart", cart_at),
                    bounds,
                    |b, key| {
                        b.carts.insert(key, cart);
                    },
                );
                let arrow_at = Vec3::new(2.0, 65.0, 3.0);
                let arrow = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    arrow_at,
                    None,
                );
                assert!(arrow.arrow.is_some());
                let bounds = arrow.bounds_at(arrow_at);
                admit_at(
                    game,
                    lp,
                    (4, "minecraft:arrow", arrow_at),
                    bounds,
                    |b, key| {
                        b.projectiles.insert(key, arrow);
                    },
                );
                let trident_at = Vec3::new(4.0, 65.0, 5.0);
                let trident = ThrownTrident::remote(trident_at, 0.0, 0.0);
                let bounds = trident.bounds_at(trident_at);
                admit_at(
                    game,
                    lp,
                    (2, "minecraft:trident", trident_at),
                    bounds,
                    |b, key| {
                        b.tridents.insert(key, trident);
                    },
                );
                let bolt_at = Vec3::new(5.0, 64.0, 6.0);
                let (bolt, _, _) = Bolt::new(false);
                let bounds = Aabb::new(bolt_at, bolt_at);
                admit_at(
                    game,
                    lp,
                    (3, "minecraft:lightning_bolt", bolt_at),
                    bounds,
                    |b, key| {
                        b.bolts.insert(key, bolt);
                    },
                );
                // Mark guest 12 loaded so both loaded and unloaded guest paths are exercised.
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.loaded = true)
                    .unwrap();
                let rod = ItemStack {
                    item: Arc::from("minecraft:fishing_rod"),
                    count: 1,
                    damage: 0,
                    extra: None,
                };
                assert!(game.use_fishing_rod(lp, &rod));
                game.as_player(lp, 12, |game, lp| {
                    assert!(game.use_fishing_rod(lp, &rod));
                })
                .unwrap();
                game.common.level.enabled_features = sunrise_sim::save::FeatureFlagIds::from(vec![
                    "minecraft:vanilla".to_owned(),
                    "minecraft:redstone_experiments".to_owned(),
                ]);

                // Exercise Full -> PlacementPreview -> ScheduledControl -> Full on one warm backing.
                let sequence = [
                    LevelAccessMode::Full,
                    LevelAccessMode::PlacementPreview,
                    LevelAccessMode::ScheduledControl,
                    LevelAccessMode::Full,
                ];
                for mode in sequence {
                    let expected = fresh_oracle(game, lp, mode);
                    let actual = game.with_level_mode(lp, mode, |_, level, _| capture(level));
                    assert_eq!(actual, expected, "local actor {mode:?}");
                    if mode == LevelAccessMode::Full {
                        assert!(!actual.guest_boxes.is_empty());
                        assert_eq!(actual.arrow_boxes.len(), 2);
                        assert_eq!(actual.trigger_hooks.len(), 2);
                        assert_eq!(actual.trigger_extras.len(), 1);
                        assert_eq!(actual.cart_boxes.len(), 1);
                        assert!(actual.fire_players.len() >= 2);
                    }
                }
                // Exercise guest-actor turns so building_player_boxes is populated and verified.
                game.as_player(lp, 12, |game, lp| {
                    for mode in sequence {
                        let expected = fresh_oracle(game, lp, mode);
                        let actual = game.with_level_mode(lp, mode, |_, level, _| capture(level));
                        assert_eq!(actual, expected, "guest actor {mode:?}");
                        if mode == LevelAccessMode::Full {
                            assert!(actual.building_player_boxes.is_some());
                        }
                    }
                })
                .unwrap();

                // Pin exact zero allocations for the warmed scratch fill on populated inputs.
                let _ = Arc::clone(&sunrise_gameplay_common::game::AIR_ITEM);
                let mut scratch = std::mem::take(&mut game.server.level_access_scratch);
                let _ = game.fill_level_access_scratch(lp, LevelAccessMode::Full, &mut scratch);
                let (_, fill_allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.fill_level_access_scratch(lp, LevelAccessMode::Full, &mut scratch)
                });
                assert_eq!(fill_allocs, 0);
                game.server.level_access_scratch = scratch;

                // Unwind inside the closure restores warm scratch cleanly for the next entry.
                let cap_before = game.server.level_access_scratch.cart_boxes.capacity();
                assert!(cap_before > 0);
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.with_level_access_mode(lp, LevelAccessMode::Full, |_, _, _| {
                        panic!("intentional unwind");
                    });
                }));
                assert!(panicked.is_err());
                assert!(game.server.level_access_scratch.cart_boxes.is_empty());
                assert!(game.server.level_access_scratch.cart_boxes.capacity() >= cap_before);
                let after =
                    game.with_level_mode(lp, LevelAccessMode::Full, |_, level, _| capture(level));
                assert_eq!(after, fresh_oracle(game, lp, LevelAccessMode::Full));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn idle_flat_world_tick_world_allocation_budget() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::world_loading::WorldRequest;
        use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;
        use sunrise_sim::{
            save::WorldPreset,
            world_options::{FlatSettings, WorldOptions},
        };

        let root = tempfile::tempdir().unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.join_world_rest().unwrap();
                let options = WorldOptions {
                    world_type: WorldPreset::Flat,
                    flat_settings: Some(FlatSettings {
                        structure_overrides: Vec::new(),
                        ..FlatSettings::default()
                    }),
                    structures: false,
                    ..WorldOptions::default()
                };
                let mut request = WorldRequest::new(
                    "idle_flat",
                    Some("Idle flat"),
                    Some(1),
                    false,
                    Some(&options),
                    game.common.level.rule_registry.clone(),
                )
                .unwrap();
                request.save_root = root.path().to_path_buf();
                let prepared = game.prepare_world_and_rules(request).unwrap();
                game.native_lifecycle_open_started(lp);
                game.finish_open_world(lp, prepared).unwrap();

                assert!(lp.common.lv.world_flat);
                assert!(game.server.lan.is_none());
                assert!(lp.common.lv.bodies.mobs.iter().next().is_none());
                assert!(lp.common.lv.world.block_entities.is_empty());

                // Warm lazy tables and reusable buffers before measuring one steady-state world tick.
                game.tick_world(lp, true).unwrap();
                game.tick_world(lp, true).unwrap();
                let (result, allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_world(lp, true));
                result.unwrap();

                let (blocks_res, blocks_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_blocks(lp));
                blocks_res.unwrap();
                let (sched_res, sched_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_scheduled(lp));
                sched_res.unwrap();
                let (pistons_res, pistons_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_moving_pistons(lp));
                pistons_res.unwrap();
                let (be_res, be_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_block_entities(lp));
                be_res.unwrap();
                let (mobs_res, mobs_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_mobs(lp));
                mobs_res.unwrap();
                let (creatures_res, creatures_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_creature_entities(lp));
                creatures_res.unwrap();
                let ((), spawn_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.spawn_natural(lp));
                let ((), sculk_ent_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_sculk_entities(lp));
                let (sculk_blk_res, sculk_blk_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_sculk_blocks(lp));
                sculk_blk_res.unwrap();
                let ((), be_srv_allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.tick_block_entity_servers(lp)
                });
                let ((), effects_allocs) =
                    sunrise_threads::allocation_count::measure(|| game.tick_effects(lp, true));
                let ((), with_level_full_allocs) =
                    sunrise_threads::allocation_count::measure(|| {
                        game.with_level_mode(lp, LevelAccessMode::Full, |_, _, _| ())
                    });
                let ((), with_level_sched_allocs) =
                    sunrise_threads::allocation_count::measure(|| {
                        game.with_level_mode(lp, LevelAccessMode::ScheduledControl, |_, _, _| ())
                    });
                eprintln!(
                    "idle_flat_world_tick_world chunks={} allocs={allocs} \
                     tick_blocks={blocks_allocs} tick_scheduled={sched_allocs} \
                     tick_moving_pistons={pistons_allocs} tick_block_entities={be_allocs} \
                     tick_mobs={mobs_allocs} tick_creature_entities={creatures_allocs} \
                     spawn_natural={spawn_allocs} tick_sculk_entities={sculk_ent_allocs} \
                     tick_sculk_blocks={sculk_blk_allocs} tick_block_entity_servers={be_srv_allocs} \
                     tick_effects={effects_allocs} with_level_full={with_level_full_allocs} \
                     with_level_sched={with_level_sched_allocs}",
                    lp.common.lv.world.chunks.len(),
                );
                assert_eq!(allocs, 1, "idle flat tick_world allocation count changed");
                assert_eq!(spawn_allocs, 0);
                assert_eq!(sculk_ent_allocs, 0);
                assert_eq!(sculk_blk_allocs, 0);
                assert_eq!(effects_allocs, 0);
                assert_eq!(with_level_full_allocs, 0);
                assert_eq!(with_level_sched_allocs, 0);
                assert_eq!(blocks_allocs, 0);
                assert_eq!(sched_allocs, 0);
                assert_eq!(pistons_allocs, 0);
                assert_eq!(be_allocs, 1);
                assert_eq!(mobs_allocs, 0);
                assert_eq!(creatures_allocs, 0);
                assert_eq!(be_srv_allocs, 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn warmed_tick_mobs_with_mobs_and_guests_allocates_nothing() {
        use crate::game::native_entity_refs::tests::{
            prepare_entity_ticking_neighborhood, with_game,
        };
        use crate::game::native_guest_turn_tests::{
            add_fixture_guest_listening, give_admitted_guest_body, open_fixture_hub,
        };
        use crate::game::server_side::lan::tests::put_mob_key;
        use crate::game::world_loading::WorldRequest;
        use mod_api::__private::entity_types as vt;
        use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;
        use sunrise_sim::{
            mobs::{Mob, MobEvent, sensor_scan_tests},
            motion::PlayerMotion,
            save::WorldPreset,
            world_options::{FlatSettings, WorldOptions},
        };

        const MOBS: u32 = 8;
        const SURFACE_Y: f64 = -60.0;

        let root = tempfile::tempdir().unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.join_world_rest().unwrap();
                let options = WorldOptions {
                    world_type: WorldPreset::Flat,
                    flat_settings: Some(FlatSettings {
                        structure_overrides: Vec::new(),
                        ..FlatSettings::default()
                    }),
                    structures: false,
                    ..WorldOptions::default()
                };
                let mut request = WorldRequest::new(
                    "mobs_guests_flat",
                    Some("Mobs guests flat"),
                    Some(1),
                    false,
                    Some(&options),
                    game.common.level.rule_registry.clone(),
                )
                .unwrap();
                request.save_root = root.path().to_path_buf();
                let prepared = game.prepare_world_and_rules(request).unwrap();
                game.native_lifecycle_open_started(lp);
                game.finish_open_world(lp, prepared).unwrap();
                assert!(lp.common.lv.world_flat);

                assert!(game.common.ui.rules.set(
                    "spawn_mobs",
                    sunrise_game_data::gamerules::Value::Bool(false)
                ));
                prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                lp.lv.chunk_ticking.tickets.update(None);

                let spawn_cows = |game: &mut ServerGame<'_>,
                                  lp: &mut crate::game::server_side::ServerTurn,
                                  range: std::ops::Range<u32>| {
                    for id in range {
                        let mut mob = Mob::new(sensor_scan_tests::kind(), 0.0);
                        mob.persistent = true;
                        let at =
                            Vec3::new(4.5 + f64::from(id % 8), SURFACE_Y, 8.5 + f64::from(id / 8));
                        let key = put_mob_key(game, lp, 101 + id, vt::COW, at, mob);
                        game.with_mob_synced(lp, key, |work| {
                            work.set_no_ai(true);
                            work.set_no_gravity(true);
                        })
                        .expect("the mob is live");
                    }
                };
                spawn_cows(game, lp, 0..MOBS);

                lp.common.pl.player.clear();
                open_fixture_hub(game, lp);
                let mut receivers = Vec::new();
                for (index, conn) in [12_u32, 13].into_iter().enumerate() {
                    receivers.push(add_fixture_guest_listening(game, conn));
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(index, |guest| guest.loaded = true);
                    let at = Vec3::new(3.0 + f64::from(conn), SURFACE_Y, 5.0);
                    let body = PlayerMotion::new(game.motion, at);
                    give_admitted_guest_body(game, lp, conn, body, false);
                }

                assert!(lp.common.lv.bodies.mobs.len() >= MOBS as usize);
                assert!(game.server.lan.as_ref().unwrap().hub.guests.len() >= 2);
                assert!(game.level_players_iter(lp).count() >= 2);

                // Warm lazy tables and reusable buffers, with the chunk map consuming each tick's store notices as the level tick does.
                for _ in 0..3 {
                    game.tick_mobs(lp).unwrap();
                    game.tick_chunk_map(lp);
                    receivers.iter().for_each(|rx| rx.try_iter().for_each(drop));
                }
                assert!(lp.common.lv.bodies.mobs.len() >= MOBS as usize);

                let (walk_8_res, walk_8) = sunrise_threads::allocation_count::measure(|| {
                    game.tick_entities_walk(lp, true)
                });
                walk_8_res.unwrap();
                let (fin_8_res, fin_8) = sunrise_threads::allocation_count::measure(|| {
                    game.finish_walk_mob_systems(lp, &[])
                });
                fin_8_res.unwrap();
                assert_eq!(fin_8, 0, "finish_walk_mob_systems must allocate nothing");

                let mut conns = Vec::with_capacity(4);
                let mut views = Vec::with_capacity(4);
                game.fill_resume_guest_views(lp, &mut conns, &mut views);
                let ((), resume_allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.fill_resume_guest_views(lp, &mut conns, &mut views);
                });
                assert_eq!(views.len(), 2);
                assert_eq!(
                    resume_allocs, 0,
                    "warmed parked guest projection must allocate nothing"
                );

                // Double mob count and verify zero additional allocations per mob.
                spawn_cows(game, lp, MOBS..(MOBS * 2));
                for _ in 0..3 {
                    game.tick_mobs(lp).unwrap();
                    game.tick_chunk_map(lp);
                    receivers.iter().for_each(|rx| rx.try_iter().for_each(drop));
                }
                assert!(lp.common.lv.bodies.mobs.len() >= (MOBS * 2) as usize);

                let (walk_16_res, walk_16) = sunrise_threads::allocation_count::measure(|| {
                    game.tick_entities_walk(lp, true)
                });
                walk_16_res.unwrap();
                let (fin_16_res, fin_16) = sunrise_threads::allocation_count::measure(|| {
                    game.finish_walk_mob_systems(lp, &[])
                });
                fin_16_res.unwrap();
                assert_eq!(
                    fin_16, 0,
                    "finish_walk_mob_systems(16) must allocate nothing"
                );
                assert_eq!(
                    walk_16, walk_8,
                    "warmed tick_entities_walk with LAN guests must add 0 allocations per mob"
                );

                game.common
                    .creatures
                    .guest_buf_pool
                    .push(Vec::with_capacity(4));
                let cycle =
                    |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn| {
                        let creatures = &mut game.common.creatures;
                        let mut events = creatures.take_event_buf();
                        events.push(MobEvent::LocalSound(
                            "entity.breeze.idle_ground",
                            [0.0; 3],
                            1.0,
                            1.0,
                        ));
                        let mut guests = creatures.take_guest_buf();
                        lp.lv.mob_outputs.append(&mut events, &mut guests);
                        creatures.recycle_event_buf(events);
                        creatures.recycle_guest_buf(guests);
                        game.deliver_pending_mob_actions(lp).unwrap();
                    };
                for _ in 0..3 {
                    cycle(game, lp);
                }
                let ((), batch_allocs) = sunrise_threads::allocation_count::measure(|| {
                    for _ in 0..8 {
                        cycle(game, lp);
                    }
                });
                assert_eq!(
                    batch_allocs, 0,
                    "warmed mob batch delivery must reuse the pooled event and guest buffers"
                );
                assert!(!game.common.creatures.event_buf_pool.is_empty());
                assert!(!game.common.creatures.guest_buf_pool.is_empty());
            });
        });
    }
}

#[cfg(test)]
mod player_fire_tests {
    use crate::game::{
        commands::{Target, data::DataRef},
        native_entity_refs::tests::{bind_acting_guest, bind_local_player, with_game_at},
        native_guest_turn_tests::{give_admitted_guest_body, with_guest_body},
        server_side::ServerTurn,
    };
    use sunrise_core::{
        geometry::Vec3,
        nbt::{self, Limits, NamedTag, Tag},
    };
    use sunrise_protocol::{
        buf::Reader,
        ids::play::clientbound::TAG_QUERY,
        packets::play::{Clientbound, EntityTagQuery, Serverbound},
    };
    use sunrise_sim::{
        lan::{GuestRead, Out, PlayerSender, playerdata},
        motion::PlayerMotion,
        save::Level,
    };

    const FIRE_CASES: [(i32, i16); 9] = [
        (32_768, -32_768),
        (-32_769, 32_767),
        (160, 160),
        (0, 0),
        (-20, -20),
        (32_767, 32_767),
        (-32_768, -32_768),
        (i32::MAX, -1),
        (i32::MIN, 0),
    ];

    fn with_fire_test_game(test: impl FnOnce(&mut crate::game::ServerGame<'_>, &mut ServerTurn)) {
        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
        ]);
        with_game_at(root, |game| game.with_turn(test));
    }

    fn assert_fire_bytes(bytes: &[u8], ticks: i32, expected: i16) {
        let header = [2, 0, 4, b'F', b'i', b'r', b'e'];
        let field = bytes
            .windows(header.len() + 2)
            .find(|field| field.starts_with(&header))
            .expect("short Fire tag");
        assert_eq!(field[header.len()..], expected.to_be_bytes(), "{ticks}");
    }

    #[test]
    #[ignore = "daily"]
    fn player_fire_vanilla_owner_save_and_command_keep_the_low_short() {
        with_fire_test_game(|game, lp| {
            let at = Vec3::new(8.5, 200.0, 8.5);
            let body = PlayerMotion::new(game.motion, at);
            game.hold_console_body(lp, Box::new(body));
            bind_local_player(game, lp, 1, 1);
            for (ticks, expected) in FIRE_CASES {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .set_remaining_fire_ticks(ticks);
                game.sync_level(lp);
                let saved = game.level.player_tag(&Default::default());
                assert_eq!(saved.get("Fire"), Some(&Tag::Short(expected)), "{ticks}");
                let bytes = nbt::write_named(
                    &NamedTag {
                        name: "".into(),
                        tag: saved,
                    },
                    Limits::saved(),
                )
                .unwrap();
                assert_fire_bytes(&bytes, ticks, expected);

                let saved = nbt::read_named(&bytes, Limits::saved()).unwrap().0.tag;
                let mut level = Level::default();
                level.read_player(&saved);
                level.player_extra = Some(saved);
                let mut reloaded = PlayerMotion::new(game.motion, at);
                reloaded.load_saved_state_once(&mut true, &level).unwrap();
                assert_eq!(reloaded.fire_ticks, i32::from(expected), "{ticks}");
                let inspected = game.data_of(lp, &DataRef::Entity(Target::Player)).unwrap();
                assert_eq!(
                    inspected.get("Fire"),
                    Some(&Tag::Short(expected)),
                    "{ticks}"
                );
            }
        });
    }

    fn with_tag_query_guest(
        test: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut ServerTurn,
            &std::sync::mpsc::Receiver<Out>,
        ),
    ) {
        with_fire_test_game(|game, lp| {
            let at = Vec3::new(8.5, 200.0, 8.5);
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, at));
            let forged = game.server.players.forged_actor();
            forged.conn = Some(2);
            forged.entity = Some(2);
            forged.name = Some("FireWitness".into());
            forged.uuid = Some(2);
            bind_acting_guest(game, lp);
            *game.server.players.forged_actor() = Default::default();
            lp.common.pl.player.clear();

            let (tx, rx) = std::sync::mpsc::channel();
            let host = game.server.lan.as_mut().unwrap();
            host.hub.guests.update(0, |guest| {
                guest.sender = PlayerSender::new(tx, Default::default());
                guest.loaded = true;
            });
            let key = host.hub.guests[0].player;
            game.server.players.get_mut(key).unwrap().server.permission = 2;
            let body = PlayerMotion::new(game.motion, at);
            give_admitted_guest_body(game, lp, 2, body, false);

            test(game, lp, &rx);
        });
    }

    fn query_entity(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut ServerTurn,
        rx: &std::sync::mpsc::Receiver<Out>,
        entity: i32,
    ) -> Tag {
        game.lan_guest_packet(
            lp,
            2,
            Serverbound::EntityTagQuery(EntityTagQuery {
                transaction: 1,
                entity,
            }),
        );
        let response = rx
            .try_iter()
            .find_map(|out| {
                let Out::Packet(body) = out else {
                    return None;
                };
                let mut reader = Reader::new(&body);
                if reader.varint().unwrap() != TAG_QUERY {
                    return None;
                }
                match Clientbound::decode_reader(TAG_QUERY, reader).unwrap() {
                    Clientbound::TagQuery(response) => Some(response),
                    _ => unreachable!(),
                }
            })
            .expect("debug tag response");
        assert_eq!(response.transaction, 1);
        response.tag
    }

    #[test]
    #[ignore = "daily"]
    fn player_fire_vanilla_guest_live_save_and_tag_query_keep_the_low_short() {
        with_tag_query_guest(|game, lp, rx| {
            for (ticks, expected) in FIRE_CASES {
                with_guest_body(game, 2, |parts| {
                    parts
                        .body
                        .motion_mut()
                        .unwrap()
                        .set_remaining_fire_ticks(ticks);
                });
                let host = game.server.lan.as_ref().unwrap();
                let read = GuestRead::of(host.hub.guest(2).unwrap(), &game.server.players)
                    .expect("the guest's record is home");
                let saved = playerdata::player_tag(
                    read.row,
                    read.player,
                    read.body,
                    read.progress,
                    read.mode,
                    &Default::default(),
                );
                assert_eq!(saved.get("Fire"), Some(&Tag::Short(expected)), "{ticks}");
                let tag = query_entity(game, lp, rx, 2);
                assert_eq!(tag.get("Fire"), Some(&Tag::Short(expected)), "{ticks}");
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_fire_vanilla_command_and_tag_query_keep_the_low_short() {
        with_tag_query_guest(|game, lp, rx| {
            crate::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                lp,
                sunrise_core::position::ChunkPos::new(0, 0),
            );
            let Some(Target::Mob(id)) = game
                .summon_with_nbt(lp, "minecraft:cow", [8.5, 200.0, 8.5], "{}")
                .unwrap()
            else {
                panic!("expected a resident cow");
            };
            for (ticks, expected) in FIRE_CASES.into_iter().chain([(40_000, -25_536)]) {
                let cow = lp
                    .common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(id).unwrap())
                    .unwrap();
                assert!(game.edit_server(lp).set_fire_ticks(cow, ticks));
                let inspected = game.data_of(lp, &DataRef::Entity(Target::Mob(id))).unwrap();
                assert_eq!(
                    inspected.get("Fire"),
                    Some(&Tag::Short(expected)),
                    "{ticks}"
                );
                let queried = query_entity(game, lp, rx, id as i32);
                assert_eq!(queried.get("Fire"), Some(&Tag::Short(expected)), "{ticks}");
            }
        });
    }
}
