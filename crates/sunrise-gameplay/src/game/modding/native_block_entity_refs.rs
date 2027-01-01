//! Block entity handles: storage writes join the journal; `set_changed` settles with the root commit. Raw mod storage writes and restores synthesize no notice.
use crate::game::{ServerGame, server_side::native_menus::PendingMenuOpen};
use mod_api::__private::game::*;
use mod_api::{
    BlockEntityAt, BlockEntityDataError, BlockEntityError, BlockEntityItemError, BlockEntityRef,
    BlockEntityShapes, BlockEntityShapesError, LevelRef, LevelWriteError, PlayerRef,
    TransactionContext,
};
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::position::BlockPos;
use sunrise_game_data::block_entity_nbt;
use sunrise_gameplay_common::game::container_loot_level::LootTarget;
use sunrise_gameplay_common::game::native_block_entity_read::{
    loaded_block_entity, mod_item_slots, mod_payload, save_with_metadata, save_without_metadata,
};
use sunrise_items::items::ItemStack;
use sunrise_level::block_entities::TakenType;
use sunrise_level::containers::{BlockEntity, ModBlockEntity};
use sunrise_sim::save;
use sunrise_world::registry::BlockStateId;

impl ServerGame<'_> {
    pub fn block_entity_sync(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Result<(), LevelWriteError> {
        if !self.common.is_logical_server() {
            return Err(LevelWriteError::Unavailable);
        }
        let fields = entity.fields();
        if self.block_entity_identity(lp, fields.level, fields.position) != Some(entity) {
            return Err(LevelWriteError::Stale);
        }
        let world = if fields.level.dimension() == lp.common.lv.dim().key() {
            &mut lp.common.lv.world
        } else {
            self.server
                .levels
                .0
                .home_mut_of(fields.level.dimension_id())
                .map(|l| &mut l.common.world)
                .ok_or(LevelWriteError::Stale)?
        };
        let [x, y, z] = fields.position;
        sunrise_gameplay_common::game::block_notifications::notify_block_clients(world, (x, y, z));
        Ok(())
    }
    /// The data of the block entity at `pos`, as saved without identity or position
    /// metadata, for the hook that hears its block's removal: the entity is gone from
    /// the world by then, so it is read first. None for a block without one, or while
    /// no mod listens.
    pub(in crate::game::server_side) fn removed_block_entity_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<Compound> {
        if !mod_api::__private::listened(mod_api::HookId::PlayerDestroyedBlock) {
            return None;
        }
        let entity = loaded_block_entity(&lp.common.lv.world, pos)?;
        let block = &self.common.pack.assets.registry.state(state)?.name;
        save_without_metadata(
            &lp.common.lv.world,
            (pos[0], pos[1], pos[2]),
            entity,
            block,
            self.common.res.items(),
        )
    }

    /// The saved data of `entity` at `key` without identity or position metadata, with its
    /// `CustomName`, for a block `block`: what a handle to it reads.
    pub(in crate::game) fn saved_block_entity_data(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        entity: &BlockEntity,
        block: &str,
    ) -> Option<Compound> {
        save_without_metadata(
            &lp.common.lv.world,
            key,
            entity,
            block,
            self.common.res.items(),
        )
    }

    /// Opens a block entity's menu for a connected player (`ServerPlayer.openMenu`).
    /// Returns Stale for an invalidated entity; Ok(false) for a wrong-level player,
    /// non-provider, cancelled open, or an unconnected player such as a fake player.
    pub(in crate::game) fn player_open_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        self.native_block_entity_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        if self.player_handle_view(lp, player).is_none()
            || self.player_suspended(lp, player)
            || !self.handle_is_installed(lp, entity.fields().level)
        {
            return Ok(false);
        }
        let Some(key) = self.server_player_key(lp, player) else {
            return Ok(false);
        };
        let Some(conn) = self.server.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                .find(|guest| {
                    guest.player == key
                        && guest.placed
                        && !guest.disconnect_pending
                        && guest.dimension == entity.fields().level.dimension_id()
                })
                .map(|guest| guest.conn)
        }) else {
            return Ok(false);
        };
        if self.menu_click_in_progress(conn) {
            return Ok(false);
        }
        if self.menu_open_waits(lp, conn) {
            self.defer_menu_open(lp, conn, PendingMenuOpen::Block(player, entity));
            return Ok(true);
        }
        self.finish_player_open_menu(lp, conn, player, entity)
    }

    pub(in crate::game) fn finish_player_open_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        player: PlayerRef,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        let key = self.server_player_key(lp, player);
        if !self.handle_is_installed(lp, entity.fields().level)
            || self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_none_or(|guest| {
                    guest.disconnect_pending
                        || Some(guest.player) != key
                        || guest.dimension != entity.fields().level.dimension_id()
                })
            || self.player_handle_view(lp, player).is_none()
            || self.player_suspended(lp, player)
        {
            return Ok(false);
        }
        self.native_block_entity_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let [x, y, z] = entity.fields().position;
        match self.open_block_menu(lp, conn, (x, y, z)) {
            sunrise_gameplay_common::game::lan_actions::MenuOpen::Stale => {
                Err(BlockEntityError::Stale)
            }
            opened => Ok(opened == sunrise_gameplay_common::game::lan_actions::MenuOpen::Opened),
        }
    }

    /// The block entities of an open server level, moving pistons' included, in the box
    /// `min..max` and the build height, read from loaded chunks only (`ServerChunkCache.getChunkNow`,
    /// `LevelChunk.getBlockEntities`). None for reversed bounds, a stale handle or a client.
    pub(in crate::game) fn level_block_entities(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<Vec<BlockEntityAt>> {
        let world = self.native_level_world(lp, level)?;
        // The level's moving pistons as its ticks hold them now, not the copy collision reads.
        let ticks = if level.dimension() == lp.common.lv.dim().key() {
            &lp.common.lv.block_ticks
        } else {
            self.server
                .levels
                .0
                .home_of(level.dimension_id())
                .map(|l| &l.common.block_ticks)?
        };
        let registry = self.common.pack.assets.registry;
        Some(
            world
                .block_entities_in_box(min, max)?
                .into_iter()
                .filter_map(|(x, y, z)| {
                    let pos = (x, y, z);
                    let block = || registry.state(world.block(x, y, z)).map(|s| &*s.name);
                    let id = match world.block_entities.taken_type(&pos) {
                        // Taken out: it keeps its own type, whatever stands there now.
                        Some(TakenType::Mod(kind)) => {
                            return Some(BlockEntityAt::new([x, y, z], kind?));
                        }
                        Some(TakenType::Vanilla(id)) => id,
                        Some(TakenType::Container(id)) => save::chest_backed_id(id, block()?),
                        None => save::block_entity_id(world.block_entities.get(&pos)?, block()?),
                    };
                    let kind = mod_api::__private::block_entity_type_key(id)?;
                    Some(BlockEntityAt::new([x, y, z], kind))
                })
                .chain(
                    ticks
                        .moving_pistons
                        .iter()
                        .map(|(pos, _)| [pos.x, pos.y, pos.z])
                        .filter(|&pos| world.in_box(min, max, pos) && world.loaded(pos[0], pos[2]))
                        .filter_map(|pos| {
                            let kind =
                                mod_api::__private::block_entity_type_key("minecraft:piston")?;
                            Some(BlockEntityAt::new(pos, kind))
                        }),
                )
                .collect(),
        )
    }

    /// Change the lock through the same storage used by container opening and saving.
    pub(in crate::game) fn block_entity_set_lock(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        lock: Option<Compound>,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        if matches!((lp.common.lv.world.block_lock(key), &lock), (None, None))
            || matches!((lp.common.lv.world.block_lock(key), &lock), (Some(Tag::Compound(old)), Some(new)) if old == new)
        {
            return Ok(false);
        }
        let Some(mut tag) = lp
            .common
            .lv
            .world
            .block_entities
            .get(&key)
            .and_then(|current| {
                save_with_metadata(
                    &lp.common.lv.world,
                    key,
                    current,
                    &block,
                    self.common.res.items(),
                )
            })
        else {
            return Ok(false);
        };
        match lock {
            Some(lock) => {
                tag.insert("lock".into(), Tag::Compound(lock));
            }
            None => {
                tag.remove_str("lock");
            }
        }
        self.journal_block_entity(lp, key);
        lp.common.lv.world.set_block_lock(key, &Tag::Compound(tag));
        self.block_entity_updated(lp, key);
        self.container_changed(lp, key);
        Ok(true)
    }

    /// Whether `level` names the level the turn has installed: the level a player of this turn is in.
    fn handle_is_installed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.handle_dim(lp, level) == Ok(lp.common.lv.dim())
    }

    /// A loaded block entity of the server level in place, when a write may change it.
    pub(in crate::game) fn native_block_entity_write_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Option<(i32, i32, i32)> {
        if !self.handle_is_installed(lp, entity.fields().level) {
            return None;
        }
        let pos = entity.fields().position;
        self.native_block_entity_target(lp, entity)?;
        Some((pos[0], pos[1], pos[2]))
    }

    /// The block entity's key and block name when a write may change it.
    fn native_block_entity_write_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Option<((i32, i32, i32), String)> {
        let key = self.native_block_entity_write_key(lp, entity)?;
        let block = self
            .common
            .pack
            .assets
            .registry
            .state(lp.common.lv.world.block(key.0, key.1, key.2))?
            .name
            .clone();
        Some((key, block))
    }

    /// Set a mod block entity's menu data slot silently in the current transaction.
    /// Ok(false) for a vanilla entity, invalid slot or equal value; Stale for an invalidated
    /// or unwritable handle. Notification is explicit; this does not resize slots.
    pub(in crate::game) fn block_entity_set_data_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        slot: u32,
        value: i32,
    ) -> Result<bool, BlockEntityError> {
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let Some(block_entity) = self.mod_block_entity_write_target(lp, key) else {
            return Ok(false);
        };
        let index = slot as usize;
        if block_entity
            .data
            .get(index)
            .is_none_or(|current| *current == value)
        {
            return Ok(false);
        }
        self.write_mod_block_entity(lp, key, |block_entity| block_entity.data[index] = value);
        Ok(true)
    }

    /// Sizes a mod block entity's transient menu data using the same silent
    /// write and journal as scalar data-slot writes.
    pub(in crate::game) fn block_entity_set_data_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        values: Vec<i32>,
    ) -> Result<bool, BlockEntityDataError> {
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityDataError::Stale)?;
        let block_entity = self
            .mod_block_entity_write_target(lp, key)
            .ok_or(BlockEntityDataError::Unavailable)?;
        if block_entity.data == values {
            return Ok(false);
        }
        self.write_mod_block_entity(lp, key, |block_entity| block_entity.data = values);
        Ok(true)
    }

    fn mod_block_entity_write_target<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> Option<&'a ModBlockEntity> {
        let BlockEntity::Mod(block_entity) = lp.common.lv.world.block_entities.get(&key)? else {
            return None;
        };
        Some(block_entity)
    }

    // The target was resolved above, and journaling invokes no listener that could replace it.
    fn write_mod_block_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        edit: impl FnOnce(&mut ModBlockEntity),
    ) {
        self.journal_block_entity(lp, key);
        self.edit_mod_block_entity(lp, key, edit);
    }

    /// `edit` on a resolved mod holder; the caller journaled the storage. Notification is the
    /// mod's explicit responsibility, including any notice it wants while restoring storage.
    fn edit_mod_block_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        edit: impl FnOnce(&mut ModBlockEntity),
    ) {
        let BlockEntity::Mod(block_entity) =
            lp.common.lv.world.block_entities.get_mut(&key).unwrap()
        else {
            unreachable!("resolved mod holder replaced before its write")
        };
        edit(block_entity);
    }

    /// Replace internal storage under the existing transaction; external ITEMS routing is separate.
    pub(in crate::game) fn block_entity_set_item_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        tx: &TransactionContext,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<bool, BlockEntityItemError> {
        if !self.transaction_context_is_current(tx) {
            return Err(BlockEntityItemError::InvalidContext);
        }
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityItemError::Stale)?;
        let block_entity = self
            .mod_block_entity_write_target(lp, key)
            .ok_or(BlockEntityItemError::Unavailable)?;
        mod_item_slots(&lp.common.lv.world, key, slot)?;
        if let Some(stack) = &stack {
            if stack.count == 0
                || stack.item.as_ref() == "minecraft:air"
                || self.items().get(&stack.item).is_none()
            {
                return Err(BlockEntityItemError::InvalidStack);
            }
            let limit = self.stack_max_size(stack);
            if stack.count > limit {
                return Err(BlockEntityItemError::StackTooLarge {
                    count: stack.count,
                    limit,
                });
            }
        }
        let index = slot as usize;
        if block_entity.items.get(index).and_then(Option::as_ref) == stack.as_ref()
            && !block_entity.has_opaque_item_slot(index)
        {
            return Ok(false);
        }
        // A slot of a list already its full length: the journal keeps that slot, not the
        // entity's whole saved data. A list still to grow is kept whole, length and all.
        if index < block_entity.items.len() {
            self.journal_block_entity_slot(lp, key, index);
            self.edit_mod_block_entity(lp, key, |block_entity| {
                *block_entity.item_slot_mut(index) = stack;
            });
        } else {
            self.write_mod_block_entity(lp, key, |block_entity| {
                *block_entity.item_slot_mut(index) = stack;
            });
        }
        self.journal_chunk_save(lp, (key.0 >> 4, key.2 >> 4));
        Ok(true)
    }

    /// Merges `data` into the block entity's saved data and loads it, as `/data merge block`
    /// does (`BlockDataAccessor.setData`: `loadWithComponents`, `setChanged`, then
    /// `sendBlockUpdated`, so comparators re-read it and clients get the update). `id`, `x`,
    /// `y` and `z` in `data` are ignored. Ok(true) when data changed; Ok(false) for data
    /// nested too deep, no change, or data the entity cannot load. Stale or unwritable
    /// handles return BlockEntityError::Stale. Inside a transaction an
    /// abort puts the block entity, its name, `lock`, loot table roll and attachments back.
    pub(in crate::game) fn block_entity_merge_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(lp, entity, data, false, true)
    }

    /// `merge_data` with `BlockEntity.setChanged` only: no `Level.sendBlockUpdated`.
    pub(in crate::game) fn block_entity_merge_data_quiet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(lp, entity, data, false, false)
    }

    /// Replaces the saved payload, retaining identity and position metadata.
    /// Uses the same transactional load and client update path as `merge_data`.
    /// Ok(false) for unsupported data or no change; Stale for an invalidated handle.
    pub(in crate::game) fn block_entity_replace_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(lp, entity, data, true, true)
    }

    /// `replace_data` with `BlockEntity.setChanged` only: no `Level.sendBlockUpdated`.
    pub(in crate::game) fn block_entity_replace_data_quiet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(lp, entity, data, true, false)
    }

    fn write_block_entity_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        data: Compound,
        replace: bool,
        send: bool,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let nbt = Tag::Compound(mod_payload(data));
        if sunrise_game_data::nbt_path::too_deep(&nbt, 0) {
            return Ok(false);
        }
        let Some(old) = lp
            .common
            .lv
            .world
            .block_entities
            .get(&key)
            .and_then(|current| {
                save_with_metadata(
                    &lp.common.lv.world,
                    key,
                    current,
                    &block,
                    self.common.res.items(),
                )
            })
            .map(Tag::Compound)
        else {
            return Ok(false);
        };
        let slotted = (save::block_mod_item_slots(&block) > 0)
            .then(|| save::block_entity_encode::mod_items_path(&block));
        let merged = loaded_payload(&old, &nbt, replace, slotted);
        if merged == old {
            return Ok(false);
        }
        self.journal_block_entity(lp, key);
        let cleared = matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::Mod(current)) if current.shapes_cleared()
        );
        if !self.load_block_entity_data(lp, key, &merged) {
            return Ok(false);
        }
        if cleared
            && let Some(BlockEntity::Mod(loaded)) = lp.common.lv.world.block_entities.get_mut(&key)
        {
            loaded.keep_shapes_cleared(true);
        }
        // `BlockDataAccessor.setData`: `setChanged`, then `sendBlockUpdated` unless the mod
        // keeps the send for `block_entity_sync`.
        if send {
            self.block_entity_updated(lp, key);
        } else {
            lp.common.lv.world.modified.insert((key.0 >> 4, key.2 >> 4));
        }
        self.container_changed(lp, key);
        Ok(true)
    }

    /// `RandomizableContainer.setLootTable(table, seed)` on a mod container: kept beside the
    /// block entity as a vanilla chest's is, and rolled by its first access
    /// (`container_loot::unpack_loot`).
    pub(in crate::game) fn block_entity_set_loot_table(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        table: &str,
        seed: i64,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let Some(entity) = lp.common.lv.world.block_entities.get(&key) else {
            return Err(BlockEntityError::Stale);
        };
        let Some(table) = sunrise_game_data::identifier::normalize_id(table) else {
            return Ok(false);
        };
        if !matches!(entity, BlockEntity::Mod(_)) || !save::randomizable_container(entity, &block) {
            return Ok(false);
        }
        // The table and seed as `trySaveLootTable` writes them and a reload reads them back:
        // the identifier in full, and no seed for 0.
        let pending = save::PendingContainerLoot {
            table: Tag::String(table.as_str().into()),
            seed: (seed != 0).then_some(Tag::Long(seed)),
        };
        let current = lp
            .common
            .lv
            .world
            .chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|chunk| chunk.saved.as_ref())
            .and_then(|saved| saved.pending_loot.get(&key));
        if current.is_some_and(|current| {
            current.table_id() == table && current.seed_value().unwrap_or(0) == seed
        }) {
            return Ok(false);
        }
        self.journal_block_entity(lp, key);
        lp.common.lv.world.with_chunk_extras(key, |extras| {
            extras.pending_loot.insert(key, pending);
        });
        lp.common.lv.world.modified.insert((key.0 >> 4, key.2 >> 4));
        Ok(true)
    }

    /// `RandomizableContainer.unpackLootTable(null)`, what vanilla's `getItem`, `setItem`,
    /// `removeItem` and `isEmpty` run first: a pending table rolls into the container's empty
    /// slots now, with no player. False when no table waits.
    pub(in crate::game) fn block_entity_unpack_loot_table(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        let (key, _) = self
            .native_block_entity_write_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        if !self.block_loot_pending(lp, key) {
            return Ok(false);
        }
        self.journal_block_entity(lp, key);
        self.unpack_loot(lp, LootTarget::Block(key), None);
        Ok(true)
    }

    /// `BlockEntity.setChanged` in the handle's level: at once outside a transaction, else at the root commit for the same holder only.
    pub(in crate::game) fn block_entity_set_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        self.in_handle_level(
            lp,
            entity.fields().level,
            BlockEntityError::Stale,
            BlockEntityError::Stale,
            |game, lp| {
                let key = game
                    .native_block_entity_write_key(lp, entity)
                    .ok_or(BlockEntityError::Stale)?;
                let holder = lp
                    .common
                    .lv
                    .world
                    .block_entities
                    .identity(key)
                    .ok_or(BlockEntityError::Stale)?;
                game.after_commit(
                    lp,
                    sunrise_gameplay_common::game::transactions::After::ChangedHolder {
                        holder,
                        silent: false,
                    },
                );
                Ok(true)
            },
        )
    }

    /// Starts or stops the runtime ticker without saving or notifying.
    pub(in crate::game) fn block_entity_set_ticking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        ticking: bool,
    ) -> Result<bool, BlockEntityError> {
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        // A first-load callback can run before the block entity pass has built its tables.
        self.ensure_block_entity_tables(lp);
        // Only a ticker on the shared list can be stopped or started (not a shulker box's lid).
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        if !lp.common.lv.world.block_entities.ticks_at(key, state.0) {
            return Ok(false);
        }
        Ok(lp.common.lv.world.block_entities.set_ticking(key, ticking))
    }

    /// Removes any resident block entity in place (`Level.removeBlockEntity`,
    /// `LevelChunk.removeBlockEntity`, `BlockEntity.setRemoved`), without changing its
    /// block or state and without running `pre_remove_side_effects`.
    pub(in crate::game) fn block_entity_remove(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Result<(), BlockEntityError> {
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        let current = lp
            .common
            .lv
            .world
            .block_entities
            .get(&key)
            .ok_or(BlockEntityError::Stale)?;
        let effects = sunrise_gameplay_common::game::transactions::RemovedBlockEntityEffects {
            pos: key,
            state,
            sculk: matches!(current, BlockEntity::Sculk(_)),
            jukebox: matches!(current, BlockEntity::Jukebox(_)),
            beacon: matches!(current, BlockEntity::Beacon(_)),
            gateway: matches!(current, BlockEntity::EndGateway(_)),
            had_shapes: matches!(current, BlockEntity::Mod(entity) if entity.shapes().is_some()),
        };
        let deferred = self.journal_explicit_remove_block_entity(lp, key, effects);
        // LevelChunk.removeBlockEntity (i) + (iv): remove from map, retire attachments and
        // watches, invalidate generation, and free/remove the ticker.
        lp.common.lv.world.block_entities.remove(&key);
        lp.common.lv.world.block_names.remove(&key);
        lp.common
            .lv
            .world
            .forget_block_entity_source_unmodified(key);
        lp.lv.hoppers.remove(&key);
        if !deferred {
            self.apply_removed_block_entity_effects(lp, effects);
        }
        Ok(())
    }

    /// Runs the `LevelChunk.removeBlockEntity` / `BlockEntity.setRemoved` effects
    /// (steps ii and iii, plus gateway cache cleanup and neighbour updates when a mod
    /// block entity's published shapes disappeared): immediately outside a transaction,
    /// or at root commit when deferred.
    pub(in crate::game) fn apply_removed_block_entity_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effects: sunrise_gameplay_common::game::transactions::RemovedBlockEntityEffects,
    ) {
        // (ii) Server-side game-event listener unregister (LevelChunk.java:486-493).
        if effects.sculk {
            self.sculk_unregister_listener(lp, effects.pos);
        }
        if effects.gateway {
            lp.lv
                .anims
                .gateway_servers
                .remove(&[effects.pos.0, effects.pos.1, effects.pos.2]);
        }
        let at = BlockPos::new(effects.pos.0, effects.pos.1, effects.pos.2);
        // (iii) BlockEntity.setRemoved subclass effects: JukeboxBlockEntity stops its
        // song, BeaconBlockEntity plays its deactivation sound.
        if effects.jukebox {
            lp.common
                .lv
                .level_events
                .push(sunrise_world::level::LevelEvent::GameEvent {
                    pos: at,
                    event: "minecraft:jukebox_stop_play",
                    state: Some(effects.state),
                });
            lp.common
                .lv
                .level_events
                .push(sunrise_world::level::LevelEvent::LevelEvent {
                    id: 1011,
                    pos: at,
                    data: 0,
                    source: None,
                });
        }
        if effects.beacon {
            lp.common
                .lv
                .level_events
                .push(sunrise_world::level::LevelEvent::Sound {
                    pos: at,
                    sound: "minecraft:block.beacon.deactivate".into(),
                    source: None,
                    volume: 1.0,
                    pitch: 1.0,
                });
        }
        if effects.jukebox || effects.beacon {
            let _ = self.server_process_level_events(lp);
        }
        // Fluids and neighbours read published shapes; notify them when shapes disappear,
        // matching `block_entity_set_shapes(..., None)`.
        if effects.had_shapes {
            let state = lp
                .common
                .lv
                .world
                .block(effects.pos.0, effects.pos.1, effects.pos.2);
            self.with_level(lp, |b, level, ticks| {
                let block = b.block(state);
                b.update_neighbors_at(level, ticks, at, block);
            });
            let _ = self.server_process_level_events(lp);
        }
    }

    /// Register a generation-bound observer in its level's keyed contents index.
    pub(in crate::game) fn block_entity_watch_contents(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        source: mod_api::BlockPos,
        enabled: bool,
    ) -> Result<(), mod_api::ContentsWatchError> {
        let fields = entity.fields();
        if !self.handle_is_installed(lp, fields.level)
            || self.block_entity_identity(lp, fields.level, fields.position) != Some(entity)
        {
            return Err(mod_api::ContentsWatchError::Stale);
        }
        let [x, y, z] = fields.position;
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::ContentsChanged,
            lp.common.lv.world.block(x, y, z),
        ) {
            return Err(mod_api::ContentsWatchError::NotSubscribed);
        }
        self.journal_block_entity(lp, (x, y, z));
        let observer = lp
            .common
            .lv
            .world
            .block_entities
            .identity((x, y, z))
            .unwrap();
        lp.common.lv.world.block_entities.contents_watches.set(
            observer,
            (source.x, source.y, source.z),
            enabled,
        );
        Ok(())
    }

    /// Publishes the shapes the block entity's block has in place of its declared ones, or
    /// clears them with None. Applied at once, to the queries that follow, and the block's
    /// neighbours are notified; clients get them with the block entity update. Inside a
    /// transaction an abort puts the old ones back.
    pub fn block_entity_set_shapes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        shapes: Option<BlockEntityShapes>,
    ) -> Result<bool, BlockEntityShapesError> {
        let key = self
            .native_block_entity_write_key(lp, entity)
            .ok_or(BlockEntityShapesError::Stale)?;
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        if !self.common.collision.publishes_shapes(state) {
            return Err(BlockEntityShapesError::NotDeclared);
        }
        let shapes = shapes
            .map(sunrise_level::containers::PublishedShapes::new)
            .transpose()?
            .map(std::sync::Arc::new);
        let Some(current) = self.mod_block_entity_write_target(lp, key) else {
            return Err(BlockEntityShapesError::Stale);
        };
        if current.shapes() == shapes.as_deref() {
            return Ok(false);
        }
        if cfg!(debug_assertions)
            && shapes
                .as_ref()
                .is_some_and(|shapes| shapes.reaches_past_one_cell())
        {
            static WARNED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
            let block = self
                .common
                .pack
                .assets
                .registry
                .state(state)
                .map(|s| s.name.clone());
            if let (Some(block), Ok(mut warned)) = (block, WARNED.lock())
                && !warned.contains(&block)
            {
                log::warn!(
                    "{block}: a published shape has a box beyond one block of the block; collision never finds it"
                );
                warned.push(block);
            }
        }
        self.write_mod_block_entity(lp, key, |block_entity| {
            block_entity.set_shapes(shapes);
        });
        self.block_entity_updated(lp, key);
        // Fluids and other neighbours read the shape: tell them it changed (the shulker lid's
        // `doNeighborUpdates`, without its shape updates).
        let at = BlockPos::new(key.0, key.1, key.2);
        self.with_level(lp, |b, level, ticks| {
            let block = b.block(state);
            b.update_neighbors_at(level, ticks, at, block);
        });
        Ok(true)
    }

    /// The custom name (`Nameable.getCustomName`) as plain text. None when the block entity
    /// has none or isn't nameable (chests, barrels, furnaces, hoppers, brewing stands,
    /// banners, beacons, enchanting tables, command blocks...), or for a stale handle or a
    /// client.
    pub(in crate::game) fn block_entity_name(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Option<String> {
        let (world, block_entity) = self.native_block_entity_target(lp, entity)?;
        let [x, y, z] = entity.fields().position;
        match block_entity {
            BlockEntity::Banner(banner) => banner.name.clone(),
            _ => world.block_names.get(&(x, y, z)).map(|name| match name {
                Tag::String(text) => text.to_string_lossy(),
                component => sunrise_game_data::component::name_text(component).plain(),
            }),
        }
    }

    /// The players whose open menu holds this block entity's container (for openers'
    /// containers, `ContainerOpenersCounter.getEntitiesWithContainerOpen`'s players), from the menus the opener counts read
    /// (`tick_mod_container_viewers`, `ChestBlockEntity$1.isOwnContainer`). Guests in
    /// its level, not spectators nor fake players, then the acting player for a menu
    /// their action opened, which the hub records when the action ends. None for a
    /// stale handle or a client.
    pub(in crate::game) fn block_entity_viewers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
    ) -> Option<Vec<PlayerRef>> {
        if !self.common.is_logical_server() {
            return None;
        }
        self.native_block_entity_target(lp, entity)?;
        let fields = entity.fields();
        let level = fields.level;
        let [x, y, z] = fields.position;
        let key = (x, y, z);
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let mut viewers: Vec<PlayerRef> = self
            .server
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.simulation_iter())
            .filter(|g| {
                // The acting guest's mode is live in `Game` during its turn; the hub
                // hears of a change only in the put-back at the end of `guest_turn`.
                let spectator = if self.server.players.actor_uuid() == Some(g.uuid) {
                    self.common.spectator(&lp.common)
                } else {
                    sunrise_sim::lan::GuestRead::of(g, &players).is_some_and(|g| g.spectator())
                };
                g.participates_online()
                    && g.placed
                    && !spectator
                    && g.dimension == level.dimension_id()
                    && players.menus(g.player).is_some_and(|menus| {
                        menus.menu_holds(g.menu.as_ref(), key, fields.generation)
                    })
            })
            .filter_map(|g| self.server_player_ref(lp, g.player))
            .collect();
        if self.handle_is_installed(lp, level)
            && !self.server.players.actor_fake()
            && !self.common.spectator(&lp.common)
            && lp.common.pl.container.is_some_and(|open| {
                open == key || self.common.chest_other_half(&lp.common, open) == Some(key)
            })
            && let Some(player) = self.native_acting_player(lp)
            && !viewers.contains(&player)
        {
            viewers.push(player);
        }
        Some(viewers)
    }

    /// Sets the custom name, or clears it with None, as an anvil-renamed item placed with
    /// `components` sets `CustomName`. Plain text only. Clients get a block entity update.
    /// Ok(false) for an entity that is not nameable; Stale for an invalidated or
    /// unwritable handle. Inside a transaction an abort puts the name back.
    pub(in crate::game) fn block_entity_set_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: BlockEntityRef,
        name: Option<&str>,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(lp, entity)
            .ok_or(BlockEntityError::Stale)?;
        let nameable = lp
            .common
            .lv
            .world
            .block_entities
            .get(&key)
            .is_some_and(|current| nameable(key, current, &block, self.common.res.items()));
        if !nameable {
            return Ok(false);
        }
        self.journal_block_entity(lp, key);
        match lp.common.lv.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Banner(banner)) => banner.name = name.map(str::to_owned),
            _ => {
                match name {
                    Some(name) => lp
                        .common
                        .lv
                        .world
                        .block_names
                        .insert(key, Tag::String(name.into())),
                    None => lp.common.lv.world.block_names.remove(&key),
                };
            }
        }
        self.block_entity_updated(lp, key);
        Ok(true)
    }
}

/// The compound a merge (or, with `replace`, a replace) of `payload` loads over the block entity
/// saved as `old`. A replace keeps the identity, position and published shapes, which are not
/// the payload's to replace.
/// `slotted` is the items path of a block with declared container slots.
fn loaded_payload(old: &Tag, payload: &Tag, replace: bool, slotted: Option<&[String]>) -> Tag {
    let base = if replace {
        let mut metadata = Compound::new();
        if let Tag::Compound(fields) = old {
            for key in ["id", "x", "y", "z", sunrise_level::containers::SHAPES_KEY] {
                if let Some(value) = fields.get(&key.into()) {
                    metadata.insert(key.into(), value.clone());
                }
            }
        }
        // A saved block entity always has a component patch, empty when it has none.
        metadata.insert("components".into(), Tag::Compound(Compound::new()));
        // Likewise an empty container always has its empty list.
        if let (Some(path), Tag::Compound(fields)) = (slotted, old) {
            block_entity_nbt::carry_empty_items(fields, &mut metadata, path);
        }
        Tag::Compound(metadata)
    } else {
        old.clone()
    };
    sunrise_sim::data_cmd::merged(&base, payload)
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn merge_and_replace_keep_the_published_shapes_whatever_the_payload_carries() {
        use sunrise_level::containers::SHAPES_KEY;
        let shapes = Tag::Compound(Compound::from([(
            "collision".into(),
            Tag::LongArray(vec![1, 2, 3, 4, 5, 6]),
        )]));
        let old = Tag::Compound(Compound::from([
            ("id".into(), Tag::String("test:bus".into())),
            ("x".into(), Tag::Int(1)),
            ("progress".into(), Tag::Int(7)),
            ("kept".into(), Tag::Int(9)),
            (SHAPES_KEY.into(), shapes.clone()),
        ]));
        // A payload that carries the key, to overwrite it or to remove it.
        let colliding = || {
            mod_payload(Compound::from([
                ("progress".into(), Tag::Int(8)),
                ("id".into(), Tag::String("other:type".into())),
                (SHAPES_KEY.into(), Tag::Compound(Compound::new())),
            ]))
        };
        for replace in [false, true] {
            let loaded = loaded_payload(&old, &Tag::Compound(colliding()), replace, None);
            assert_eq!(loaded.get(SHAPES_KEY), Some(&shapes), "replace: {replace}");
            // The ordinary field applies, and the identity stays.
            assert_eq!(loaded.get("progress"), Some(&Tag::Int(8)));
            assert_eq!(loaded.get("id"), Some(&Tag::String("test:bus".into())));
            // A merge keeps the fields the payload omits; a replace drops them.
            assert_eq!(loaded.get("kept").is_some(), !replace);
        }
    }

    #[test]
    fn replacing_with_the_data_an_entity_already_holds_loads_nothing() {
        let old = Tag::Compound(Compound::from([
            ("id".into(), Tag::String("test:bus".into())),
            ("x".into(), Tag::Int(1)),
            ("y".into(), Tag::Int(2)),
            ("z".into(), Tag::Int(3)),
            ("components".into(), Tag::Compound(Compound::new())),
            ("fuel".into(), Tag::Int(1)),
        ]));
        let same = Tag::Compound(Compound::from([("fuel".into(), Tag::Int(1))]));
        assert_eq!(loaded_payload(&old, &same, true, None), old);
        assert_eq!(loaded_payload(&old, &same, false, None), old);
        // A replace without a patch still clears one the entity holds.
        let Tag::Compound(mut patched) = old.clone() else {
            unreachable!()
        };
        let patch = Compound::from([("minecraft:custom_name".into(), Tag::String("Box".into()))]);
        patched.insert("components".into(), Tag::Compound(patch));
        assert_eq!(
            loaded_payload(&Tag::Compound(patched), &same, true, None),
            old
        );
    }

    #[test]
    fn replacing_an_empty_container_with_its_other_data_loads_nothing() {
        let parse = |s: &str| sunrise_core::nbt::parse_snbt(s).unwrap().0;
        let path = ["Inventory".to_string(), "Items".to_string()];
        for (path, old) in [
            (&[][..], "{components:{},fuel:4,Items:[]}"),
            (&path[..], "{components:{},fuel:4,Inventory:{Items:[]}}"),
        ] {
            let old = parse(old);
            let same = parse("{fuel:4}");
            assert_eq!(loaded_payload(&old, &same, true, Some(path)), old);
            // A slotless block's `Items` is the mod's own, and a replace removes it.
            assert_ne!(loaded_payload(&old, &same, true, None), old);
        }
    }

    #[test]
    fn replacing_or_merging_an_empty_nested_container_with_legacy_items_keeps_them() {
        let parse = |s: &str| sunrise_core::nbt::parse_snbt(s).unwrap().0;
        let path = ["Inventory".to_string(), "Items".to_string()];
        let old = parse(r#"{id:"test:vault",x:1,y:2,z:3,components:{},Inventory:{Items:[]}}"#);
        let legacy = parse(r#"{Items:[{Slot:0b,id:"minecraft:stone",count:2}]}"#);
        let expected_items = parse(r#"[{Slot:0b,id:"minecraft:stone",count:2}]"#);
        for replace in [true, false] {
            let Tag::Compound(mut merged) = loaded_payload(&old, &legacy, replace, Some(&path))
            else {
                unreachable!()
            };
            block_entity_nbt::lift_items(&mut merged, &path);
            assert_eq!(
                merged.get_str("Items"),
                Some(&expected_items),
                "replace={replace}"
            );
            assert!(merged.get_str("Inventory").is_none(), "replace={replace}");
        }
    }
}

/// Whether the block entity keeps a `CustomName` (`Nameable`): its saved form does.
fn nameable(
    pos: (i32, i32, i32),
    entity: &BlockEntity,
    block: &str,
    items: &sunrise_items::items::Items,
) -> bool {
    let mut tag = save::block_entity_encode::encode(pos, entity, block, items);
    if let Tag::Compound(map) = &mut tag {
        map.insert("CustomName".into(), Tag::String("x".into()));
    }
    block_entity_nbt::canonical(&tag).is_some_and(|tag| tag.get("CustomName").is_some())
}

#[cfg(test)]
mod tests {
    use sunrise_gameplay_common::game::server_side::native_block_entity_refs::tests::compound;

    use super::*;
    use mod_api::HostTransaction;
    #[cfg(test)]
    use mod_api::ServerHost;
    use mod_api::TransactionError;
    use std::sync::Arc;
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_level::world::World;
    use sunrise_level::{chunk::Chunk, containers::ModBlockEntityFields};
    #[cfg(test)]
    use sunrise_world::registry::BlockStateId;

    #[test]
    fn saved_data_omits_metadata_but_keeps_contents() {
        let world = World::new(BlockStateId(0), 0);
        let entity = BlockEntity::Chest(vec![None; 27]);
        let data = save_without_metadata(
            &world,
            (1, 64, 2),
            &entity,
            "minecraft:chest",
            &Default::default(),
        )
        .unwrap();
        for key in ["id", "x", "y", "z"] {
            assert!(!data.contains_key(&key.into()));
        }
        assert!(data.contains_key(&"Items".into()));
    }

    /// What a reader of a vanilla machine's progress (a crafting CPU's estimate, a progress
    /// line) needs is in `BlockEntity.saveWithoutMetadata`, which `block_entity_data` returns:
    /// a furnace's cooking and burning timers and the fuel's speed, a brewing stand's brew
    /// timer counting down, its total, its fuel and its bottles.
    #[test]
    fn saved_data_carries_vanilla_machine_progress() {
        use sunrise_level::{
            brewing::BrewingStand,
            containers::{Furnace, FurnaceKind},
        };
        let world = World::new(BlockStateId(0), 0);
        let int = |data: &Compound, key: &str| match data.get(&key.into()) {
            Some(Tag::Int(value)) => *value,
            other => panic!("{key} is {other:?}"),
        };
        let float = |data: &Compound, key: &str| match data.get(&key.into()) {
            Some(Tag::Float(bits)) => f32::from_bits(*bits),
            other => panic!("{key} is {other:?}"),
        };
        let slots = |data: &Compound| match data.get_str("Items") {
            Some(Tag::List(items)) => items
                .iter()
                .map(|item| match item.get("Slot") {
                    Some(Tag::Byte(slot)) => *slot,
                    other => panic!("slot is {other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("Items is {other:?}"),
        };

        let furnace = BlockEntity::Furnace(Furnace {
            kind: FurnaceKind::BlastFurnace,
            items: [Some(ItemStack::new("minecraft:raw_iron", 3)), None, None],
            lit_remaining: 750,
            lit_total: 800,
            cooking_timer: 40,
            cooking_total: 100,
            speed: 2.0,
            recipes_used: Default::default(),
        });
        let data = save_without_metadata(
            &world,
            (0, 64, 0),
            &furnace,
            "minecraft:blast_furnace",
            &Default::default(),
        )
        .unwrap();
        assert_eq!(int(&data, "cooking_time_spent"), 40);
        assert_eq!(int(&data, "cooking_total_time"), 100);
        assert_eq!(int(&data, "lit_time_remaining"), 750);
        assert_eq!(int(&data, "lit_total_time"), 800);
        assert_eq!(float(&data, "speed_multiplier"), 2.0);
        assert_eq!(slots(&data), vec![0], "the input slot is held");

        let mut stand = BrewingStand::new();
        stand.brew_time = 150;
        stand.total_brew_time = 400;
        stand.fuel = 12;
        stand.items[0] = Some(ItemStack::new("minecraft:potion", 1));
        stand.items[2] = Some(ItemStack::new("minecraft:potion", 1));
        stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
        let stand = BlockEntity::Brewing(Box::new(stand));
        let data = save_without_metadata(
            &world,
            (1, 64, 0),
            &stand,
            "minecraft:brewing_stand",
            &Default::default(),
        )
        .unwrap();
        assert_eq!(int(&data, "BrewTime"), 150);
        assert_eq!(int(&data, "total_brew_time"), 400);
        assert_eq!(int(&data, "Fuel"), 12);
        assert_eq!(float(&data, "speed_multiplier"), 1.0);
        assert_eq!(
            slots(&data),
            vec![0, 2, 3],
            "two bottles and the ingredient"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn block_entity_sync_targets_the_live_holder_even_when_ticking_or_parked() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_gameplay_common::game::Dim;

        if run_fresh_cases(
            "game::server_side::native_block_entity_refs::tests::block_entity_sync_targets_the_live_holder_even_when_ticking_or_parked",
            "SUNRISE_BLOCK_ENTITY_SYNC_CHILD",
            &["holder"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let key = (1, 64, 1);
                let pos = [key.0, key.1, key.2];
                let level = game.level(lp, "minecraft:overworld").unwrap();
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(key, BlockEntity::Chest(vec![None; 27]));
                lp.common.lv.world.open_block_log();
                let holder = game.block_entity(lp, level, pos).unwrap();
                let (lease, entity) = lp.common.lv.world.block_entities.take(&key).unwrap();
                assert!(game.block_entity(lp, level, pos).is_none());
                assert_eq!(holder.sync(&mut game.at(lp)), Ok(()));
                assert_eq!(lp.common.lv.world.block_log.as_deref(), Some(&[key][..]));
                assert!(
                    !lp.common.lv.world.pending_blocks.is_empty(),
                    "a notification with no block write is pending for its holder"
                );
                assert!(lp.common.lv.world.block_entities.put(lease, entity));
                lp.common.lv.world.open_block_log();

                (lp.common.lv.dim() != Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok())
                .expect("entered Nether");
                lp.common.lv.world.open_block_log();
                assert_eq!(holder.sync(&mut game.at(lp)), Ok(()));
                assert_eq!(lp.common.lv.dim(), Dim::Nether);
                assert!(lp.common.lv.world.block_log.as_ref().unwrap().is_empty());
                assert_eq!(
                    game.native_level_world(lp, level)
                        .unwrap()
                        .block_log
                        .as_deref(),
                    Some(&[key][..]),
                );

                let world = game
                    .server
                    .levels
                    .0
                    .home_mut_of("minecraft:overworld")
                    .map(|l| &mut l.common.world)
                    .unwrap();
                world.block_entities.remove(&key);
                world
                    .block_entities
                    .insert(key, BlockEntity::Chest(vec![None; 27]));
                assert_eq!(holder.sync(&mut game.at(lp)), Err(LevelWriteError::Stale));
                assert_eq!(
                    game.native_level_world(lp, level)
                        .unwrap()
                        .block_log
                        .as_deref(),
                    Some(&[key][..]),
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn retained_handles_reject_replacements_and_rollback_restores_identity() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game};
        if run_fresh_cases(
            "game::server_side::native_block_entity_refs::tests::retained_handles_reject_replacements_and_rollback_restores_identity",
            "SUNRISE_RETAINED_HANDLES_CHILD",
            &["holder"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let pos = (1, 64, 1);
                let holder = || {
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        "test:holder".into(),
                        ModBlockEntityFields {
                            nbt: compound("{count:3}"),
                            ..Default::default()
                        },
                    )))
                };
                lp.common.lv.world.block_entities.insert(pos, holder());
                let original = game.block_entity(lp, level, [1, 64, 1]).unwrap();
                game.with_level(lp, |_, host, ticks| {
                    let wrapped = super::super::mod_api_host::LevelTicks::new(&*host, ticks);
                    assert_eq!(
                        mod_api::LevelHost::block_entity(&wrapped, [1, 64, 1]),
                        mod_api::LevelHost::block_entity(&*host, [1, 64, 1]),
                    );
                    assert_eq!(
                        mod_api::LevelHost::block_entity(&wrapped, [1, 64, 1]),
                        Some(original),
                    );
                    assert_eq!(
                        mod_api::LevelHost::block_entity(&wrapped, [1, 400, 1]),
                        None,
                    );
                    // The ticks wrapper hands the same reads through, saved data included.
                    let data = mod_api::LevelHost::block_entity_data(&*host, original);
                    assert_eq!(
                        data.as_ref().and_then(|data| data.get_str("count")),
                        Some(&mod_api::Tag::Int(3))
                    );
                    assert_eq!(
                        mod_api::LevelHost::block_entity_data(&wrapped, original),
                        data,
                    );
                });
                assert_eq!(original.set_data_slots(&mut game.at(lp), vec![7]), Ok(true));
                let mut tentative = None;
                let _: Result<(), ()> = game.storage_transaction(lp, |game, lp, _| {
                    game.journal_block_entity(lp, pos);
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert(pos, BlockEntity::Chest(vec![]));
                    assert_eq!(original.data_slots(&game.at_ref(lp)), None);
                    tentative = game.block_entity(lp, level, [1, 64, 1]);
                    Err(())
                });
                assert_eq!(original.data_slots(&game.at_ref(lp)), Some(vec![7]));
                assert_eq!(tentative.unwrap().data(&game.at_ref(lp)), None);
                let (lease, taken) = lp.common.lv.world.block_entities.take(&pos).unwrap();
                assert_eq!(original.data_slots(&game.at_ref(lp)), None);
                assert!(lp.common.lv.world.block_entities.put(lease, taken));
                assert_eq!(original.data_slots(&game.at_ref(lp)), Some(vec![7]));
                lp.common.lv.world.block_entities.remove(&pos);
                lp.common.lv.world.block_entities.insert(pos, holder());
                let replacement = game.block_entity(lp, level, [1, 64, 1]).unwrap();
                assert_ne!(original, replacement);
                let stale = Err(BlockEntityError::Stale);
                assert_eq!(original.set_lock(&mut game.at(lp), None), stale);
                assert_eq!(original.set_name(&mut game.at(lp), Some("stale")), stale);
                assert_eq!(
                    original.merge_data(&mut game.at(lp), Compound::new()),
                    stale
                );
                assert_eq!(
                    original.replace_data(&mut game.at(lp), Compound::new()),
                    stale
                );
                assert_eq!(original.set_changed(&mut game.at(lp)), stale);
                assert_eq!(original.set_data_slot(&mut game.at(lp), 0, 99), stale);
                assert_eq!(
                    original.set_data_slots(&mut game.at(lp), vec![99]),
                    Err(BlockEntityDataError::Stale)
                );
                assert_eq!(
                    original.item_slot(&game.at_ref(lp), 0),
                    Err(BlockEntityItemError::Stale)
                );
                assert_eq!(replacement.data_slots(&game.at_ref(lp)), Some(vec![]));
                assert_eq!(
                    replacement.set_data_slots(&mut game.at(lp), vec![8]),
                    Ok(true)
                );
                lp.common
                    .lv
                    .world
                    .block_entities
                    .load_chunk(vec![(pos, holder())]);
                assert_eq!(
                    replacement.set_data_slots(&mut game.at(lp), vec![99]),
                    Err(BlockEntityDataError::Stale)
                );
            });
        });
    }

    #[test]
    fn lookup_requires_loaded_chunk_and_tracks_removal_and_replacement() {
        let mut world = World::new(BlockStateId(0), 0);
        let pos = [-1, 64, 0];
        let key = (-1, 64, 0);
        world.block_entities.insert(key, BlockEntity::Chest(vec![]));
        assert!(loaded_block_entity(&world, pos).is_none());
        world.chunks.insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
        assert!(matches!(
            loaded_block_entity(&world, pos),
            Some(BlockEntity::Chest(_))
        ));
        world.block_entities.remove(&key);
        assert!(loaded_block_entity(&world, pos).is_none());
        world
            .block_entities
            .insert(key, BlockEntity::DaylightDetector);
        assert!(matches!(
            loaded_block_entity(&world, pos),
            Some(BlockEntity::DaylightDetector)
        ));
        let (lease, detached) = world.block_entities.take(&key).unwrap();
        assert!(loaded_block_entity(&world, pos).is_none());
        assert!(world.block_entities.put(lease, detached));
        assert!(matches!(
            loaded_block_entity(&world, pos),
            Some(BlockEntity::DaylightDetector)
        ));
        let outside_pos = [-1, world.shape.max_y(), 0];
        world
            .block_entities
            .insert((-1, outside_pos[1], 0), BlockEntity::DaylightDetector);
        assert!(loaded_block_entity(&world, outside_pos).is_none());
        let below_pos = [-1, world.shape.min_y - 1, 0];
        world
            .block_entities
            .insert((-1, below_pos[1], 0), BlockEntity::DaylightDetector);
        assert!(loaded_block_entity(&world, below_pos).is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn an_abort_puts_back_the_lock_and_the_loot_table_roll() {
        use super::super::native_entity_refs::tests::with_game;
        use mod_api::BlockUpdateFlags;
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let chest = game.pack.assets.registry.default_state("minecraft:chest");
                let flags = BlockUpdateFlags::NEIGHBORS;
                assert_eq!(
                    game.level_set_block(lp, level, [0, 64, 0], chest.unwrap(), flags),
                    Ok(true)
                );
                let chest = game.block_entity(lp, level, [0, 64, 0]).unwrap();
                let key = (0, 64, 0);
                let lock = compound("{lock:{items:\"minecraft:stick\"}}");
                let table = compound("{LootTable:\"minecraft:chests/simple_dungeon\"}");
                let before = lp.common.lv.world.block_entity_extras(key);

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert!(
                        chest
                            .set_lock(host, Some(compound("{items:\"minecraft:stick\"}")))
                            .unwrap()
                    );
                    assert!(chest.merge_data(host, table.clone()).unwrap());
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(lp.common.lv.world.block_entity_extras(key), before);
                assert!(lp.common.lv.world.block_lock(key).is_none());

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let committed: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert!(chest.merge_data(host, lock.clone()).unwrap());
                    assert!(chest.merge_data(host, table.clone()).unwrap());
                    Ok(())
                });
                assert_eq!(committed, Ok(()));
                assert!(lp.common.lv.world.block_lock(key).is_some());
                assert_ne!(lp.common.lv.world.block_entity_extras(key), before);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_entity_remove_mod_and_vanilla_and_stale_cases() {
        use super::super::native_entity_refs::tests::with_game;
        use mod_api::BlockUpdateFlags;
        use sunrise_gameplay_common::game::Dim;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let registry = game.pack.assets.registry;

                // 1. Mod block entity: leaves block & state untouched, invalidates handle, clears
                //    name/lock/watches, does not mark chunk unsaved, does not drop items.
                let mod_key = (1, 64, 1);
                let mod_pos = [1, 64, 1];
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(1, 64, 1, stone).unwrap();
                let mut mod_be = ModBlockEntity::new(
                    "test:holder".into(),
                    ModBlockEntityFields {
                        nbt: compound("{count:9}"),
                        ..Default::default()
                    },
                );
                *mod_be.item_slot_mut(0) = Some(ItemStack::new("minecraft:diamond", 4));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(mod_key, BlockEntity::Mod(Box::new(mod_be)));
                let mod_ref = game.block_entity(lp, level, mod_pos).unwrap();
                lp.common
                    .lv
                    .world
                    .block_names
                    .insert(mod_key, Tag::String("Holder".into()));
                assert_eq!(
                    mod_ref.set_lock(&mut game.at(lp), Some(Compound::new())),
                    Ok(true)
                );
                lp.common.lv.world.modified.clear();
                let items_before = lp.common.lv.bodies.items.len();

                assert_eq!(mod_ref.remove(&mut game.at(lp)), Ok(()));
                assert_eq!(lp.common.lv.world.block(1, 64, 1), stone);
                assert!(game.block_entity(lp, level, mod_pos).is_none());
                assert_eq!(
                    mod_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
                assert_eq!(mod_ref.name(&game.at_ref(lp)), None);
                assert_eq!(mod_ref.lock(&game.at_ref(lp)), None);
                assert!(!lp.common.lv.world.block_names.contains_key(&mod_key));
                assert!(lp.common.lv.world.block_lock(mod_key).is_none());
                assert_eq!(
                    lp.common.lv.bodies.items.len(),
                    items_before,
                    "preRemoveSideEffects must not run"
                );
                assert!(
                    !lp.common.lv.world.modified.contains(&(0, 0)),
                    "LevelChunk.removeBlockEntity does not mark the chunk unsaved"
                );

                // 2. Vanilla chest: leaves chest block untouched, does not drop contents, does not
                //    mark chunk modified, and next container access creates a fresh empty entity.
                let chest_key = (2, 64, 1);
                let chest_pos = [2, 64, 1];
                let chest_state = registry.default_state("minecraft:chest").unwrap();
                lp.common.lv.world.set(2, 64, 1, chest_state).unwrap();
                let mut chest_slots = vec![None; 27];
                chest_slots[0] = Some(ItemStack::new("minecraft:diamond", 3));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(chest_key, BlockEntity::Chest(chest_slots));
                let chest_ref = game.block_entity(lp, level, chest_pos).unwrap();
                assert_eq!(
                    chest_ref.set_name(&mut game.at(lp), Some("Stash")),
                    Ok(true)
                );
                lp.common.lv.world.modified.clear();
                let items_before = lp.common.lv.bodies.items.len();

                assert_eq!(chest_ref.remove(&mut game.at(lp)), Ok(()));
                assert_eq!(lp.common.lv.world.block(2, 64, 1), chest_state);
                assert!(game.block_entity(lp, level, chest_pos).is_none());
                assert_eq!(
                    chest_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
                assert_eq!(
                    lp.common.lv.bodies.items.len(),
                    items_before,
                    "chest contents must not drop"
                );
                assert!(!lp.common.lv.world.modified.contains(&(0, 0)));

                // Accessing the still-chest block recreates a fresh, empty block entity.
                game.spectator_open_menu(lp, chest_pos);
                let fresh_chest = game
                    .block_entity(lp, level, chest_pos)
                    .expect("accessing an entity-bearing chest creates a fresh entity");
                assert_ne!(fresh_chest, chest_ref);
                let fresh_data = fresh_chest.data(&game.at_ref(lp)).unwrap();
                assert!(
                    match fresh_data.get_str("Items") {
                        None => true,
                        Some(Tag::List(items)) => items.is_empty(),
                        _ => false,
                    },
                    "freshly recreated chest must be empty, got {fresh_data:?}"
                );

                // 3. Same-block property change followed by remove keeps the new property state
                //    while removing the kept block entity.
                let prop_pos = [3, 64, 1];
                lp.common.lv.world.set(3, 64, 1, chest_state).unwrap();
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((3, 64, 1), BlockEntity::Chest(vec![None; 27]));
                assert_eq!(
                    level.set_block_property(
                        &mut game.at(lp),
                        prop_pos,
                        "facing",
                        "east",
                        BlockUpdateFlags::NONE
                    ),
                    Ok(true)
                );
                let after_prop_state = lp.common.lv.world.block(3, 64, 1);
                assert_ne!(after_prop_state, chest_state);
                let prop_ref = game.block_entity(lp, level, prop_pos).unwrap();
                assert_eq!(prop_ref.remove(&mut game.at(lp)), Ok(()));
                assert_eq!(lp.common.lv.world.block(3, 64, 1), after_prop_state);
                assert!(game.block_entity(lp, level, prop_pos).is_none());

                // 4. Jukebox setRemoved: posts jukebox_stop_play and emits level event 1011.
                let jukebox_pos = [4, 64, 1];
                let jukebox_state = registry.default_state("minecraft:jukebox").unwrap();
                lp.common.lv.world.set(4, 64, 1, jukebox_state).unwrap();
                lp.common.lv.world.block_entities.insert(
                    (4, 64, 1),
                    BlockEntity::Jukebox(sunrise_level::containers::Jukebox::default()),
                );
                let jukebox_ref = game.block_entity(lp, level, jukebox_pos).unwrap();
                game.start_audio_capture();
                lp.lv.lan_events.clear();
                crate::game::sculk_server::TEST_POSTED_EVENTS
                    .with(|e| *e.borrow_mut() = Some(Vec::new()));
                assert_eq!(jukebox_ref.remove(&mut game.at(lp)), Ok(()));
                let posted = crate::game::sculk_server::TEST_POSTED_EVENTS
                    .with(|e| e.borrow_mut().take().unwrap_or_default());
                assert!(
                    posted
                        .iter()
                        .any(|(ev, _, _)| *ev == "minecraft:jukebox_stop_play"),
                    "removing a jukebox must post jukebox_stop_play, got {posted:?}"
                );
                assert!(
                    lp.lv
                        .lan_events
                        .iter()
                        .any(|e| e.kind == 1011 && e.pos == jukebox_pos),
                    "removing a jukebox must emit level event 1011, got {:?}",
                    lp.lv.lan_events
                );

                // 5. Beacon setRemoved: plays block.beacon.deactivate sound.
                let beacon_pos = [5, 64, 1];
                let beacon_state = registry.default_state("minecraft:beacon").unwrap();
                lp.common.lv.world.set(5, 64, 1, beacon_state).unwrap();
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((5, 64, 1), BlockEntity::Beacon(Default::default()));
                let beacon_ref = game.block_entity(lp, level, beacon_pos).unwrap();
                game.start_audio_capture();
                assert_eq!(beacon_ref.remove(&mut game.at(lp)), Ok(()));
                let sounds = std::mem::take(&mut game.server.pending_sounds);
                game.stop_audio_capture();
                assert!(
                    sounds
                        .iter()
                        .any(|s| s.event == "minecraft:block.beacon.deactivate"),
                    "removing a beacon must play block.beacon.deactivate, got {sounds:?}"
                );

                // 6. Stale, taken-out, unloaded, parked-level, and client-side refusals.
                let refuse_key = (6, 64, 1);
                let refuse_pos = [6, 64, 1];
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(refuse_key, BlockEntity::Chest(vec![None; 27]));
                let refuse_ref = game.block_entity(lp, level, refuse_pos).unwrap();
                let (lease, taken) = lp.common.lv.world.block_entities.take(&refuse_key).unwrap();
                assert_eq!(
                    refuse_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
                assert!(lp.common.lv.world.block_entities.put(lease, taken));

                // Parked level is not writable in place -> Stale.
                (lp.common.lv.dim() != Dim::Nether
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Nether).is_ok())
                .expect("entered Nether");
                assert_eq!(
                    refuse_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
                (lp.common.lv.dim() != Dim::Overworld
                    && !game.common.options.execution_role.is_client())
                .then_some(lp.common.lv.dim())
                .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok())
                .expect("entered Overworld");

                // Unloaded chunk -> Stale.
                lp.common.lv.world.chunks.remove(&(0, 0));
                assert_eq!(
                    refuse_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));

                // Client side -> Stale.
                game.options.execution_role =
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
                game.options.dedicated = None;
                assert_eq!(
                    refuse_ref.remove(&mut game.at(lp)),
                    Err(BlockEntityError::Stale)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_entity_remove_unregisters_sculk_sensor_listener() {
        use super::super::native_entity_refs::tests::with_game;
        use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.build_registries();
                game.set_allow_commands(true);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let level = game.level(lp, "minecraft:overworld").unwrap();

                let active_pos = [4, 64, 4];
                let removed_pos = [8, 64, 4];
                assert!(game.run_command(lp, "setblock 4 64 4 sculk_sensor strict"));
                assert!(game.run_command(lp, "setblock 8 64 4 sculk_sensor strict"));
                game.sculk_prepare(lp);
                game.sculk_sync_index(lp);

                let removed_ref = game.block_entity(lp, level, removed_pos).unwrap();
                assert_eq!(removed_ref.remove(&mut game.at(lp)), Ok(()));
                assert!(game.block_entity(lp, level, removed_pos).is_none());

                // Post a vibration equidistant from both sensors: the live one hears it,
                // while the sensor whose block entity was removed does not.
                game.post_block_game_event(lp, "minecraft:block_place", [6, 64, 4], None, None);
                let live_has_vibration = matches!(
                    lp.common.lv.world.block_entities.get(&(4, 64, 4)),
                    Some(BlockEntity::Sculk(s)) if s.vibration.selector.current.is_some()
                );
                assert!(
                    live_has_vibration,
                    "live sculk sensor must still receive game events"
                );
                assert!(
                    lp.common.lv.world.block_entities.get(&(8, 64, 4)).is_none(),
                    "removed sculk sensor must stay removed and not receive game events"
                );
                let phase = game
                    .pack
                    .assets
                    .registry
                    .state(lp.common.lv.world.block(8, 64, 4))
                    .and_then(|s| s.properties.get("sculk_sensor_phase"))
                    .map(String::as_str);
                assert_eq!(phase, Some("inactive"));
                assert!(game.block_entity(lp, level, active_pos).is_some());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_entity_remove_effects_follow_nested_transaction_level() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::native_block_entity_refs::tests::block_entity_remove_effects_follow_nested_transaction_level",
            || {
                use super::super::Dim;
                use super::super::native_entity_refs::tests::with_game;

                with_game(|game| {
                    game.with_turn(|game, lp| {
                        let gateway = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:end_gateway")
                            .unwrap();
                        let cases = [([4, 64, 4], Ok(())), ([8, 64, 4], Err(()))];
                        for dim in [Dim::Nether, Dim::Overworld] {
                            game.set_root_dim(lp, dim).unwrap();
                            let chunk = Chunk::with_layout(0, 0, lp.common.lv.world.layout());
                            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                            for ([x, y, z], _) in cases {
                                lp.common.lv.world.set(x, y, z, gateway).unwrap();
                                lp.common
                                    .lv
                                    .world
                                    .block_entities
                                    .insert((x, y, z), BlockEntity::EndGateway(Default::default()));
                                assert!(game.gateway_enter(lp, [x, y, z]));
                                assert!(!game.gateway_available(lp, [x, y, z]));
                            }
                        }
                        let overworld = game.level(lp, "minecraft:overworld").unwrap();
                        let nether = game.level(lp, "minecraft:the_nether").unwrap();

                        // A gateway's cooldown is level-local and can be read without recreating its entity.
                        let cooling_down = cases.map(|(pos, outer_outcome)| {
                            let overworld_ref = game.block_entity(lp, overworld, pos).unwrap();
                            let nether_ref = game.block_entity(lp, nether, pos).unwrap();
                            let settled = game.storage_transaction_settled(lp, |game, lp, _| {
                                crate::game::server_side::levels::LevelId::loaded(
                                    lp,
                                    game,
                                    Dim::Nether,
                                )
                                .and_then(|id| {
                                    game.run_in_level(lp, id, |game, lp| {
                                        game.storage_transaction_settled(lp, |game, lp, _| {
                                            nether_ref.remove(&mut game.at(lp))
                                        })
                                        .unwrap();
                                    })
                                    .ok()
                                })
                                .unwrap();
                                outer_outcome
                            });
                            assert_eq!(settled, outer_outcome.map_err(TransactionError::Aborted));
                            let nether_survives = game.block_entity(lp, nether, pos).is_some();
                            assert_eq!(
                                nether_survives,
                                outer_outcome.is_err(),
                                "the nested Nether removal merges into outer {outer_outcome:?}"
                            );
                            assert_eq!(game.block_entity(lp, overworld, pos), Some(overworld_ref));
                            (
                                !game.gateway_available(lp, pos),
                                crate::game::server_side::levels::LevelId::loaded(
                                    lp,
                                    game,
                                    Dim::Nether,
                                )
                                .and_then(|id| {
                                    game.run_in_level(lp, id, |game, lp| {
                                        !game.gateway_available(lp, pos)
                                    })
                                    .ok()
                                })
                                .unwrap(),
                            )
                        });
                        assert_eq!(
                            cooling_down,
                            [(true, false), (true, true)],
                            "gateway cooldowns (Overworld, Nether) after outer commit and outer abort"
                        );
                    });
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn block_entity_remove_transactions_and_self_removal_in_tick() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
        use mod_api::{
            self, BlockEntityPart, BlockEntityTickEvent, BlockPart, BlockUpdateFlags, Hooks,
            ModEntry, Mods, Registrar, RegistrationContext,
        };
        use std::sync::atomic::{AtomicU32, Ordering};
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        use sunrise_level::containers::PublishedShapes;

        if run_fresh_cases(
            "game::server_side::native_block_entity_refs::tests::block_entity_remove_transactions_and_self_removal_in_tick",
            "SUNRISE_BLOCK_ENTITY_REMOVE_TX_CHILD",
            &["tx_and_tick"],
        ) {
            return;
        }

        const BLOCK: &str = "be_remove_test:ticker";
        #[derive(Clone, Default)]
        struct SelfRemovingTicker {
            ticks: Arc<AtomicU32>,
            after_remove_stale: Arc<AtomicU32>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for SelfRemovingTicker {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                let kind = r.block_entity_type("ticker").blocks(&[BLOCK]).build();
                r.block_entity_part(&kind, self.clone()).unwrap();
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
                event
                    .register(mod_api::Block::new(BLOCK, "minecraft:stone"))
                    .unwrap();
            }
        }
        #[mod_api::sunrise_part]
        impl BlockPart for SelfRemovingTicker {}
        #[mod_api::sunrise_part]
        impl BlockEntityPart for SelfRemovingTicker {
            fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
                self.ticks.fetch_add(1, Ordering::Relaxed);
                let handle = event.subject.with_view(|view| view.handle()).unwrap();
                let host = event.subject.host();
                handle.remove(host).unwrap();
                if event.subject.with_view(|view| view.handle()).is_none() {
                    self.after_remove_stale.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let part = SelfRemovingTicker::default();
        let mods: Mods = vec![ModEntry::new("be_remove_test", Box::new(part.clone()))].into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();

        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let registry = game.pack.assets.registry;
                let chest = registry.default_state("minecraft:chest").unwrap();
                let barrel = registry.default_state("minecraft:barrel").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                let beacon = registry.default_state("minecraft:beacon").unwrap();
                let api_air = air.try_into_api().unwrap();
                let api_barrel = barrel.try_into_api().unwrap();

                // 1. Transaction abort restores entity, generation, name, lock, published shapes,
                //    and never runs deferred setRemoved effects (beacon sound).
                let abort_key = (1, 64, 1);
                let abort_pos = [1, 64, 1];
                let mut mod_be = ModBlockEntity::new(
                    "be_remove_test:ticker".into(),
                    ModBlockEntityFields {
                        nbt: compound("{kept:1}"),
                        ..Default::default()
                    },
                );
                let published = PublishedShapes::new(BlockEntityShapes {
                    outline: vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]],
                    collision: vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]],
                })
                .unwrap();
                mod_be.set_shapes(Some(Arc::new(published)));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert(abort_key, BlockEntity::Mod(Box::new(mod_be)));
                let abort_ref = game.block_entity(lp, level, abort_pos).unwrap();
                lp.common
                    .lv
                    .world
                    .block_names
                    .insert(abort_key, Tag::String("KeepMe".into()));
                assert_eq!(
                    abort_ref.set_lock(&mut game.at(lp), Some(Compound::new())),
                    Ok(true)
                );

                let beacon_pos = [2, 64, 1];
                lp.common.lv.world.set(2, 64, 1, beacon).unwrap();
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((2, 64, 1), BlockEntity::Beacon(Default::default()));
                let beacon_ref = game.block_entity(lp, level, beacon_pos).unwrap();
                game.start_audio_capture();

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    abort_ref.remove(host).unwrap();
                    beacon_ref.remove(host).unwrap();
                    assert!(host.block_entity(level, abort_pos).is_none());
                    assert_eq!(abort_ref.remove(host), Err(BlockEntityError::Stale));
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(game.block_entity(lp, level, abort_pos), Some(abort_ref));
                assert_eq!(abort_ref.name(&game.at_ref(lp)).as_deref(), Some("KeepMe"));
                assert!(abort_ref.lock(&game.at_ref(lp)).is_some());
                assert!(matches!(
                    lp.common.lv.world.block_entities.get(&abort_key),
                    Some(BlockEntity::Mod(m)) if m.shapes().is_some()
                ));
                assert_eq!(game.block_entity(lp, level, beacon_pos), Some(beacon_ref));
                let sounds = std::mem::take(&mut game.server.pending_sounds);
                game.stop_audio_capture();
                assert!(
                    sounds.is_empty(),
                    "aborted beacon removal must not emit deactivate sound, got {sounds:?}"
                );

                // 2. Transaction commit: remove followed by set_block(air) skips preRemoveSideEffects.
                let suppress_pos = [3, 64, 1];
                lp.common.lv.world.set(3, 64, 1, chest).unwrap();
                let mut chest_slots = vec![None; 27];
                chest_slots[0] = Some(ItemStack::new("minecraft:emerald", 5));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((3, 64, 1), BlockEntity::Chest(chest_slots));
                let suppress_ref = game.block_entity(lp, level, suppress_pos).unwrap();
                let items_before = lp.common.lv.bodies.items.len();

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let committed: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    suppress_ref.remove(host).unwrap();
                    assert_eq!(
                        level.set_block(host, suppress_pos, api_air, BlockUpdateFlags::NEIGHBORS),
                        Ok(true)
                    );
                    Ok(())
                });
                assert_eq!(committed, Ok(()));
                assert_eq!(lp.common.lv.world.block(3, 64, 1), air);
                assert!(game.block_entity(lp, level, suppress_pos).is_none());
                assert_eq!(
                    lp.common.lv.bodies.items.len(),
                    items_before,
                    "remove followed by set_block(air) in one tx must not drop chest items"
                );

                // 3. Transaction commit: set_block(barrel) followed by barrel.remove() still replays
                //    the first block's (chest's) preRemoveSideEffects and leaves the barrel entity gone.
                let replay_pos = [4, 64, 1];
                lp.common.lv.world.set(4, 64, 1, chest).unwrap();
                let mut replay_slots = vec![None; 27];
                replay_slots[0] = Some(ItemStack::new("minecraft:gold_ingot", 2));
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((4, 64, 1), BlockEntity::Chest(replay_slots));

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let committed: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert_eq!(
                        level.set_block(host, replay_pos, api_barrel, BlockUpdateFlags::NEIGHBORS),
                        Ok(true)
                    );
                    let barrel_ref = host
                        .block_entity(level, replay_pos)
                        .expect("set_block(barrel) must create barrel entity");
                    barrel_ref.remove(host).unwrap();
                    assert!(host.block_entity(level, replay_pos).is_none());
                    Ok(())
                });
                assert_eq!(committed, Ok(()));
                assert_eq!(lp.common.lv.world.block(4, 64, 1), barrel);
                assert!(
                    game.block_entity(lp, level, replay_pos).is_none(),
                    "barrel block entity removed after set_block must remain removed at commit"
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .any(|(_, item)| &*item.stack.item == "minecraft:gold_ingot"),
                    "first chest's preRemoveSideEffects must still replay at commit"
                );

                // 4. Self-removal inside block_entity_tick stops further loans and removes the ticker.
                let tick_pos = [5, 64, 1];
                let ticker_state = registry.default_state(BLOCK).unwrap();
                let api_ticker = ticker_state.try_into_api().unwrap();
                assert_eq!(
                    level.set_block(
                        &mut game.at(lp),
                        tick_pos,
                        api_ticker,
                        BlockUpdateFlags::NONE
                    ),
                    Ok(true)
                );
                assert!(game.block_entity(lp, level, tick_pos).is_some());
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(part.ticks.load(Ordering::Relaxed), 1);
                assert_eq!(part.after_remove_stale.load(Ordering::Relaxed), 1);
                assert!(game.block_entity(lp, level, tick_pos).is_none());
                // Subsequent ticks do not invoke the removed ticker again.
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(part.ticks.load(Ordering::Relaxed), 1);
            });
        });
    }

    fn run_set_ticking_child(name: &str, flag: &str, case: &str) -> bool {
        super::super::native_entity_refs::tests::run_fresh_cases(name, flag, &[case])
    }

    /// `set_ticking` from a first-load callback builds every machine table so capabilities resolve and the stop holds.
    #[test]
    #[ignore = "daily"]
    fn set_ticking_from_a_first_load_callback_builds_every_machine_table() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{
            Block, BlockEntityOnLoadEvent, BlockEntityPart, BlockEntitySideScope,
            BlockEntityTickEvent, BlockPart, BlocksEvent, ENERGY, FLUIDS, Hooks, ITEMS,
            ModContainer, ModEnergyBuffer, ModEntry, ModFluidTanks, Mods, Registrar,
            RegistrationContext,
        };
        use sunrise_gameplay_common::game::native_hooks::block_entity_on_load::BlockEntityOnLoadGameExt1 as _;

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::set_ticking_from_a_first_load_callback_builds_every_machine_table";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_LOAD_CHILD", "tables") {
            return;
        }

        const BLOCK: &str = "set_ticking_load:machine";

        #[derive(Clone)]
        struct Machine;
        #[mod_api::__subscriptions]
        impl Hooks for Machine {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                let kind = registrar
                    .block_entity_type("machine")
                    .blocks(&[BLOCK])
                    .build();
                registrar.block_entity_part(&kind, self.clone()).unwrap();
                let block = registrar.block_key(BLOCK);
                registrar.block_container(
                    &block,
                    ModContainer {
                        slots: 9,
                        faces: std::array::from_fn(|_| (0..9).collect()),
                        inputs: (0..9).collect(),
                        outputs: (0..9).collect(),
                        ..Default::default()
                    },
                );
                let mut tanks = ModFluidTanks::default();
                tanks.tanks = vec![4000];
                tanks.faces = std::array::from_fn(|_| vec![0]);
                tanks.inputs = vec![0];
                tanks.outputs = vec![0];
                registrar.block_fluids(&block, tanks);
                registrar.block_energy(
                    &block,
                    ModEnergyBuffer {
                        capacity: 1000,
                        max_insert: 200,
                        max_extract: 200,
                        insert_faces: [true; 6],
                        extract_faces: [true; 6],
                    },
                );
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
                event
                    .register(Block::new(BLOCK, "minecraft:stone").with_item(false))
                    .unwrap();
            }
        }
        #[mod_api::sunrise_part]
        impl BlockPart for Machine {}
        #[mod_api::sunrise_part]
        impl BlockEntityPart for Machine {
            // A ticker on the shared list, so the stop below has one to stop.
            fn block_entity_tick(&self, _: &mut BlockEntityTickEvent<'_>) {}
            fn block_entity_on_load(&self, event: &mut BlockEntityOnLoadEvent<'_>) {
                if let BlockEntitySideScope::Server(scope) = &mut event.subject {
                    let handle = scope.with_view(|view| view.handle()).unwrap();
                    assert!(handle.set_ticking(scope.host(), false).unwrap());
                }
            }
        }

        let mods: Mods = vec![ModEntry::new("set_ticking_load", Box::new(Machine))].into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
                let pos = (1, 64, 1);
                lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
                lp.common.lv.world.block_entities.insert(
                    pos,
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        BLOCK.into(),
                        Default::default(),
                    ))),
                );
                // The block entity pass has not run: no table is built yet.
                assert!(!lp.common.lv.world.block_entities.has_states());
                // The first-load callback stops the ticker, which must build every machine table.
                game.fire_pending_block_entity_loads(lp);
                assert!(lp.common.lv.world.block_entities.has_states());
                assert!(lp.common.lv.world.block_entities.has_mod_energy_table());
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .mod_container(state.0)
                        .is_some()
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .mod_fluids(state.0)
                        .is_some()
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .mod_energy(state.0)
                        .is_some()
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none()
                );
                let capability =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        let host: &mut dyn ServerHost = &mut game.at(lp);
                        (
                            level.capability(host, &ITEMS, [1, 64, 1], None).is_some(),
                            level.capability(host, &FLUIDS, [1, 64, 1], None).is_some(),
                            level.capability(host, &ENERGY, [1, 64, 1], None).is_some(),
                        )
                    };
                assert_eq!(capability(game, lp), (true, true, true));
                // The pass that follows keeps the tables and leaves the stopped ticker stopped.
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none()
                );
                assert_eq!(capability(game, lp), (true, true, true));
            });
        });
    }

    /// A load callback stopping or restarting a slot mid-pass keeps that pass from dispatching the cancelled slot.
    #[test]
    #[ignore = "daily"]
    fn a_load_callback_that_stops_the_slot_keeps_that_pass_from_ticking_it() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{
            Block, BlockEntityOnLoadEvent, BlockEntityPart, BlockEntitySideScope,
            BlockEntityTickEvent, BlockPart, BlocksEvent, Hooks, ModEntry, Mods, Registrar,
            RegistrationContext,
        };
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicU8, Ordering};

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::a_load_callback_that_stops_the_slot_keeps_that_pass_from_ticking_it";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_STOP_CHILD", "stop") {
            return;
        }

        const BLOCK: &str = "set_ticking_stop:machine";
        const NONE: u8 = 0;
        const STOP: u8 = 1;
        const STOP_AND_RESTART: u8 = 2;

        #[derive(Clone, Default)]
        struct Machine {
            ticks: Arc<Mutex<Vec<[i32; 3]>>>,
            target: Arc<Mutex<Option<BlockEntityRef>>>,
            action: Arc<AtomicU8>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Machine {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                let kind = registrar
                    .block_entity_type("machine")
                    .blocks(&[BLOCK])
                    .build();
                registrar.block_entity_part(&kind, self.clone()).unwrap();
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
                event
                    .register(Block::new(BLOCK, "minecraft:stone").with_item(false))
                    .unwrap();
            }
        }
        #[mod_api::sunrise_part]
        impl BlockPart for Machine {}
        #[mod_api::sunrise_part]
        impl BlockEntityPart for Machine {
            fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
                if let Some(pos) = event.subject.with_view(|view| view.position()) {
                    self.ticks.lock().unwrap().push(pos);
                }
            }
            fn block_entity_on_load(&self, event: &mut BlockEntityOnLoadEvent<'_>) {
                let action = self.action.load(Ordering::Relaxed);
                if action == NONE {
                    return;
                }
                let target = *self.target.lock().unwrap();
                let Some(target) = target else {
                    return;
                };
                if let BlockEntitySideScope::Server(scope) = &mut event.subject {
                    let host = scope.host();
                    assert!(target.set_ticking(host, false).unwrap());
                    if action == STOP_AND_RESTART {
                        assert!(target.set_ticking(host, true).unwrap());
                    }
                }
            }
        }

        let part = Machine::default();
        let mods: Mods = vec![ModEntry::new("set_ticking_stop", Box::new(part.clone()))].into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
                let place = |lp: &mut crate::game::server_side::ServerTurn,
                             pos: (i32, i32, i32)| {
                    lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
                    lp.common.lv.world.block_entities.insert(
                        pos,
                        BlockEntity::Mod(Box::new(ModBlockEntity::new(
                            BLOCK.into(),
                            Default::default(),
                        ))),
                    );
                };
                let ticks_of = |pos: [i32; 3]| {
                    part.ticks
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|p| **p == pos)
                        .count()
                };
                let a = (1, 64, 1);
                let b = (2, 64, 1);
                place(lp, a);
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(ticks_of([1, 64, 1]), 1);
                let handle = game.block_entity(lp, level, [1, 64, 1]).unwrap();
                *part.target.lock().unwrap() = Some(handle);

                // A load for B stops A's slot mid-pass: this pass must not dispatch it.
                place(lp, b);
                part.action.store(STOP, Ordering::Relaxed);
                assert!(!game.tick_mod_block_entity(lp, a));
                assert_eq!(ticks_of([1, 64, 1]), 1, "the stopped slot must not tick");
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(
                    ticks_of([1, 64, 1]),
                    1,
                    "the next pass leaves the stopped slot stopped"
                );
                assert_eq!(ticks_of([2, 64, 1]), 1, "the placed machine ticks");

                // Stop and restart in the callback: skip the old slot, tick the restarted one once per pass.
                part.action.store(NONE, Ordering::Relaxed);
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, true), Ok(true));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(ticks_of([1, 64, 1]), 2);
                lp.common.lv.world.block_entities.replace(
                    b,
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        BLOCK.into(),
                        Default::default(),
                    ))),
                );
                part.action.store(STOP_AND_RESTART, Ordering::Relaxed);
                assert!(!game.tick_mod_block_entity(lp, a));
                assert_eq!(
                    ticks_of([1, 64, 1]),
                    2,
                    "the slot the callback cancelled must not dispatch"
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(ticks_of([1, 64, 1]), 3, "the restarted slot ticks once");
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(ticks_of([1, 64, 1]), 4, "one tick per pass, never two");
            });
        });
    }

    /// Aborting a transaction that removed a stopped block entity restores its generation and stopped ticker.
    #[test]
    #[ignore = "daily"]
    fn an_abort_puts_back_a_stopped_ticker_stopped() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{
            Block, BlockEntityPart, BlockEntityTickEvent, BlockPart, BlockUpdateFlags, BlocksEvent,
            Hooks, ModEntry, Mods, Registrar, RegistrationContext,
        };
        use std::sync::atomic::{AtomicU32, Ordering};
        use sunrise_gameplay_common::game::api_values::TryIntoApi;

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::an_abort_puts_back_a_stopped_ticker_stopped";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_ABORT_CHILD", "abort") {
            return;
        }

        const BLOCK: &str = "set_ticking_abort:machine";

        #[derive(Clone, Default)]
        struct Ticker {
            ticks: Arc<AtomicU32>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Ticker {
            fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
                let kind = registrar
                    .block_entity_type("machine")
                    .blocks(&[BLOCK])
                    .build();
                registrar.block_entity_part(&kind, self.clone()).unwrap();
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
                event
                    .register(Block::new(BLOCK, "minecraft:stone").with_item(false))
                    .unwrap();
            }
        }
        #[mod_api::sunrise_part]
        impl BlockPart for Ticker {}
        #[mod_api::sunrise_part]
        impl BlockEntityPart for Ticker {
            fn block_entity_tick(&self, _: &mut BlockEntityTickEvent<'_>) {
                self.ticks.fetch_add(1, Ordering::Relaxed);
            }
        }

        let part = Ticker::default();
        let mods: Mods = vec![ModEntry::new("set_ticking_abort", Box::new(part.clone()))].into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
                let pos = (1, 64, 1);
                lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
                lp.common.lv.world.block_entities.insert(
                    pos,
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        BLOCK.into(),
                        Default::default(),
                    ))),
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(part.ticks.load(Ordering::Relaxed), 1);
                let handle = game.block_entity(lp, level, [1, 64, 1]).unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, false), Ok(true));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(
                    part.ticks.load(Ordering::Relaxed),
                    1,
                    "the stopped ticker does not run"
                );

                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    handle.remove(host).unwrap();
                    assert!(host.block_entity(level, [1, 64, 1]).is_none());
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(
                    game.block_entity(lp, level, [1, 64, 1]),
                    Some(handle),
                    "the abort put the entity back with its generation"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none(),
                    "the abort put the stopped ticker back stopped"
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(
                    part.ticks.load(Ordering::Relaxed),
                    1,
                    "the restored entity stayed stopped"
                );

                // A replacement placed and removed in the tx must not wake the restored stopped entity.
                let api_block = state.try_into_api().unwrap();
                let api_air = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:air")
                    .unwrap()
                    .try_into_api()
                    .unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    handle.remove(host).unwrap();
                    assert_eq!(
                        level.set_block(host, [1, 64, 1], api_air, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    assert_eq!(
                        level.set_block(host, [1, 64, 1], api_block, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    assert!(host.block_entity(level, [1, 64, 1]).is_some());
                    assert_eq!(
                        level.set_block(host, [1, 64, 1], api_air, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(
                    game.block_entity(lp, level, [1, 64, 1]),
                    Some(handle),
                    "the abort put the original entity back"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none(),
                    "the replacement's queued ticker did not wake the restored entity"
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(
                    part.ticks.load(Ordering::Relaxed),
                    1,
                    "the restored entity stayed stopped after the replacement"
                );

                // Stopping a replacement inside the tx must not overwrite the original's stop on abort.
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    handle.remove(host).unwrap();
                    assert_eq!(
                        level.set_block(host, [1, 64, 1], api_air, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    assert_eq!(
                        level.set_block(host, [1, 64, 1], api_block, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    let replacement = host.block_entity(level, [1, 64, 1]).unwrap();
                    assert_ne!(replacement, handle);
                    assert_eq!(replacement.set_ticking(host, false), Ok(true));
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(
                    game.block_entity(lp, level, [1, 64, 1]),
                    Some(handle),
                    "the abort put the original entity back after stopping its replacement"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none(),
                    "stopping the replacement did not wake the restored original entity"
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(
                    part.ticks.load(Ordering::Relaxed),
                    1,
                    "the restored entity stayed stopped after stopping its replacement"
                );

                // The explicit start still works after the abort.
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, true), Ok(true));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(part.ticks.load(Ordering::Relaxed), 2);
            });
        });
    }

    /// A ticking-to-ticking block state change keeps an explicit `set_ticking(false)` stop and preserves a live slot otherwise.
    #[test]
    #[ignore = "daily"]
    fn a_ticking_to_ticking_state_change_keeps_a_stopped_ticker_stopped() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{BlockUpdateFlags, Mods};

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::a_ticking_to_ticking_state_change_keeps_a_stopped_ticker_stopped";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_STATE_CHILD", "state") {
            return;
        }

        let mods: Mods = Vec::new().into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let unlit = host
                    .block_state_id("minecraft:furnace[facing=north,lit=false]")
                    .unwrap();
                let lit = host
                    .block_state_id("minecraft:furnace[facing=north,lit=true]")
                    .unwrap();
                let pos = (1, 64, 1);
                let at = [1, 64, 1];
                assert_eq!(
                    level.set_block(host, at, unlit, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                let handle = game.block_entity(lp, level, at).unwrap();
                let slot = lp.common.lv.world.block_entities.ticker_token(&pos);
                assert!(slot.is_some(), "a placed furnace ticks");

                // No stop: the change keeps the entity and its one live slot.
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(
                    level.set_block(host, at, lit, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(game.block_entity(lp, level, at), Some(handle));
                assert_eq!(
                    lp.common.lv.world.block_entities.ticker_token(&pos),
                    slot,
                    "a ticking-to-ticking change keeps the live slot"
                );

                // Stopped: the same change back keeps the stop, and the pass that follows leaves it.
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, false), Ok(true));
                assert_eq!(
                    level.set_block(host, at, unlit, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert_eq!(game.block_entity(lp, level, at), Some(handle));
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_none(),
                    "a ticking-to-ticking change keeps the stop"
                );

                // The explicit start still brings the ticker back.
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, true), Ok(true));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&pos)
                        .is_some()
                );
            });
        });
    }

    /// A stop holds through nested, bulk, and staged transaction settlements, while shulker boxes refuse both calls.
    #[test]
    #[ignore = "daily"]
    fn a_stop_holds_through_every_transaction_settlement() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{BlockEdit, BlockRun, BlockUpdateFlags, Mods};

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::a_stop_holds_through_every_transaction_settlement";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_SETTLE_CHILD", "settle") {
            return;
        }

        let mods: Mods = Vec::new().into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let furnace = host.block_state_id("minecraft:furnace").unwrap();
                let stone = host.block_state_id("minecraft:stone").unwrap();
                let shulker = host.block_state_id("minecraft:shulker_box").unwrap();
                let stopped = |lp: &crate::game::server_side::ServerTurn, at: [i32; 3]| {
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .ticker_token(&(at[0], at[1], at[2]))
                        .is_none()
                };
                // A ticking furnace at `at`, and its handle.
                let place = |game: &mut crate::game::ServerGame<'_>,
                             lp: &mut crate::game::server_side::ServerTurn,
                             at: [i32; 3]| {
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    assert_eq!(
                        level.set_block(host, at, furnace, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    game.tick_block_entities_with(lp, &mut ()).unwrap();
                    assert!(!stopped(lp, at));
                    game.block_entity(lp, level, at).unwrap()
                };

                // Inner tx stops, removes and commits; outer tx journaled the furnace first and aborts.
                let a = [1, 64, 1];
                let handle = place(game, lp, a);
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert_eq!(handle.set_name(host, Some("outer")), Ok(true));
                    let inner: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                        assert_eq!(handle.set_ticking(host, false), Ok(true));
                        handle.remove(host).unwrap();
                        Ok(())
                    });
                    assert_eq!(inner, Ok(()));
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(game.block_entity(lp, level, a), Some(handle));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(stopped(lp, a), "the outer abort kept the inner stop");

                // A stopped furnace journaled by a write, then replaced by a bulk edit, and aborted.
                let b = [2, 64, 1];
                let handle = place(game, lp, b);
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(handle.set_ticking(host, false), Ok(true));
                let edit = BlockEdit {
                    palette: vec![stone],
                    filters: vec![],
                    runs: vec![BlockRun {
                        x: b[0],
                        y: b[1],
                        z: b[2],
                        block: 0,
                        height: 1,
                        surface: None,
                        only: None,
                    }],
                };
                let aborted: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert_eq!(handle.set_name(host, Some("bulk")), Ok(true));
                    assert_eq!(level.edit_blocks(host, &edit), Ok(1));
                    Err(())
                });
                assert_eq!(aborted, Err(TransactionError::Aborted(())));
                assert_eq!(game.block_entity(lp, level, b), Some(handle));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(stopped(lp, b), "the bulk abort kept the stop");

                // A furnace placed and stopped inside the transaction stays stopped once committed.
                let c = [3, 64, 1];
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let committed: Result<(), TransactionError<()>> = host.transaction(|host, _| {
                    assert_eq!(
                        level.set_block(host, c, furnace, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    let placed = host.block_entity(level, c).unwrap();
                    assert_eq!(placed.set_ticking(host, false), Ok(true));
                    Ok(())
                });
                assert_eq!(committed, Ok(()));
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(stopped(lp, c), "the commit kept the staged stop");
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(stopped(lp, c));

                // A shulker box's lid ticks off the shared list: both calls refuse it.
                let d = [4, 64, 1];
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(
                    level.set_block(host, d, shulker, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let shulker_box = host.block_entity(level, d).unwrap();
                assert_eq!(shulker_box.set_ticking(host, false), Ok(false));
                assert_eq!(shulker_box.set_ticking(host, true), Ok(false));
            });
        });
    }

    /// Replacing a stopped creaking heart tears down its protector when side effects run and preserves it when skipped.
    #[test]
    #[ignore = "daily"]
    fn replacing_a_stopped_creaking_heart_honors_block_entity_side_effects() {
        use super::super::native_entity_refs::tests::with_game_at;
        use mod_api::{BlockUpdateFlags, Mods};
        use sunrise_gameplay_common::game::creatures::SpawnSite;

        const NAME: &str = "game::server_side::native_block_entity_refs::tests::replacing_a_stopped_creaking_heart_honors_block_entity_side_effects";
        if run_set_ticking_child(NAME, "SUNRISE_SET_TICKING_CREAKING_CHILD", "creaking") {
            return;
        }

        let mods: Mods = Vec::new().into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::prepared_test_root::prepared_root(&[]);
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();
        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let _ = lp
                    .common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let heart_state = host
                    .block_state_id("minecraft:creaking_heart[axis=y,creaking_heart_state=awake]")
                    .unwrap();
                let stone = host.block_state_id("minecraft:stone").unwrap();

                let spawn_heart = |game: &mut crate::game::ServerGame<'_>,
                                   lp: &mut crate::game::server_side::ServerTurn,
                                   at: [i32; 3]| {
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    assert_eq!(
                        level.set_block(host, at, heart_state, BlockUpdateFlags::NONE),
                        Ok(true)
                    );
                    let pos = (at[0], at[1], at[2]);
                    let id = game
                        .spawn_mob(
                            lp,
                            "minecraft:creaking",
                            [
                                f64::from(at[0]) + 0.5,
                                f64::from(at[1]) + 1.0,
                                f64::from(at[2]) + 0.5,
                            ],
                            true,
                            SpawnSite::Finalizing(sunrise_sim::mobs::spawn_rules::Reason::Command),
                        )
                        .expect("creaking spawns");
                    let mob_key = game.mob_key_by_id(lp, id).unwrap();
                    let uuid = lp.common.lv.store.base(mob_key).unwrap().uuid;
                    let Some(BlockEntity::CreakingHeart(heart)) =
                        lp.common.lv.world.block_entities.get_mut(&pos)
                    else {
                        panic!("expected CreakingHeart at {pos:?}");
                    };
                    heart.creaking = Some((Some(id), uuid));
                    heart.ticker = 20;
                    game.tick_block_entities_with(lp, &mut ()).unwrap();
                    let handle = game.block_entity(lp, level, at).unwrap();
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    assert_eq!(handle.set_ticking(host, false), Ok(true));
                    assert!(
                        lp.common
                            .lv
                            .world
                            .block_entities
                            .ticker_token(&pos)
                            .is_none(),
                        "heart ticker should be stopped"
                    );
                    mob_key
                };

                let a = [1, 64, 1];
                let protector_a = spawn_heart(game, lp, a);
                assert!(lp.common.lv.store.is_live(protector_a));
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(
                    level.set_block(host, a, stone, BlockUpdateFlags::CLIENTS),
                    Ok(true)
                );
                assert!(
                    !lp.common.lv.store.is_live(protector_a)
                        && !lp.common.lv.bodies.mobs.contains(protector_a),
                    "replacing a stopped creaking heart with side effects must tear down its protector"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .get(&(a[0], a[1], a[2]))
                        .is_none(),
                    "retiring creaking heart row must be removed"
                );

                let b = [3, 64, 1];
                let protector_b = spawn_heart(game, lp, b);
                assert!(lp.common.lv.store.is_live(protector_b));
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert_eq!(
                    level.set_block(
                        host,
                        b,
                        stone,
                        BlockUpdateFlags::CLIENTS
                            | BlockUpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS
                    ),
                    Ok(true)
                );
                assert!(
                    lp.common.lv.store.is_live(protector_b)
                        && lp.common.lv.bodies.mobs.contains(protector_b),
                    "UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS must preserve the protector"
                );
                assert!(
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .get(&(b[0], b[1], b[2]))
                        .is_none(),
                    "retiring creaking heart row must still be removed when side effects are skipped"
                );
                game.tick_block_entities_with(lp, &mut ()).unwrap();
                assert!(
                    lp.common.lv.store.is_live(protector_b)
                        && lp.common.lv.bodies.mobs.contains(protector_b),
                    "subsequent block-entity ticks must not tear down the preserved protector"
                );
            });
        });
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
