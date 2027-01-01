//! Server-side transaction close: nested merge, commit in place, physical restore, and journal handlers.
use super::{BlockEntity, lan_menu_data::MountClickWindow};
use crate::game::server_side::ServerTurn;
use crate::game::server_side::creatures_server::borrowed_tick::{lend_mob_synced, mob_synced_ref};
use crate::game::server_side::levels::{NotEntered, PhysicalLevel};
use crate::game::server_side::players::{Home, Players, ServerPlayers, turn_view};
use mod_api::TransactionLifecycle;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, atomic::Ordering};
use sunrise_core::fast_hash::{FxBuild, FxHashMap};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::combat_common::PlayerCredit;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::irrevocable_gate::{
    Affects, LevelInstance as GateInstance, Refusal, SharedResources,
};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::resident_memory::{self, ReleasedDeath};
use sunrise_gameplay_common::game::resident_state::LivingCold;
use sunrise_gameplay_common::game::transactions::{
    After, AfterAt, BlockReplay, BlockStep, BodyGuard, ClosingPhase, DeferredEffect, Frame, Kept,
    KeptAttachments, KeptBlock, KeptClick, KeptEnergy, KeptEquipment, KeptMenus, KeptMobEffects,
    KeptMobHealth, KeptPlayer, KeptPlayerHealth, KeptSlot, LevelJournal, LevelKey, LivingUndoFrame,
    MenuDataJournal, PlayerKey, Pos, QuickMoveNotice, QuickMoveNoticeOutcome, QuickMoveSkip,
    RemovedRow, StorageSettlement, Tagged, WindowGuard, entities, entities::TellState,
};
use sunrise_items::items::ItemStack;
use sunrise_level::{
    block_entities::BlockEntityIdentity,
    chunk::ConnectionCell,
    fast_hash::FxHashSet,
    world::{WatchedWrite, World},
};
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::{
    lan::{PlayerData, PlayerPartsRef, PlayerRecords as _, guest::Guest},
    mobs::{Mob, MobSyncedWork},
    store::{
        base::RemovalReason, classes_generated::LivingEntityC, entity_store::SyncBits,
        family::Family, key::EntityKey, level_lifetime::LevelRegistryPin as _,
        occupant::ServerOccupant,
    },
};
use sunrise_world::registry::BlockStateId;

/// The record `key` names with its saved data, from the turn's boxes while it acts, else from its slot.
fn record_refs<'a>(
    players: &'a Players,
    lp: &'a crate::game::server_side::ServerTurn,
    key: PlayerKey,
) -> Option<(PlayerPartsRef<'a>, &'a PlayerData)> {
    if players.home(key) == Home::Turn {
        return Some((turn_view(&lp.common.pl, &lp.pl), &lp.pl.data));
    }
    let record = players.get(key)?;
    Some((record.view(), &record.server.data))
}

/// The record a committed player effect answers to; none for every other effect.
fn player_effect_of(after: &After) -> Option<PlayerKey> {
    match after {
        After::PlayerDrop { player, .. }
        | After::PlayerRespawn { player, .. }
        | After::GivePickup { player, .. }
        | After::GiveRest { player, .. }
        | After::PlayerEquip { player, .. }
        | After::InventoryTrigger(player)
        | After::TriggerPlayer { player, .. }
        | After::Effect(
            DeferredEffect::CustomStat { player, .. }
            | DeferredEffect::ItemStat { player, .. }
            | DeferredEffect::RestoreStatistics(player, _)
            | DeferredEffect::ChangeAdvancement { player, .. },
        ) => Some(*player),
        _ => None,
    }
}

/// The window a guest's menu journal entry is taken from now.
pub(in crate::game) fn window_guard(guest: &Guest) -> WindowGuard {
    WindowGuard {
        conn: guest.conn,
        window: guest.menu.as_ref().map_or(0, |menu| menu.window),
        generation: guest.menu_generation,
    }
}

/// What a transaction keeps of a player's items.
fn kept_player(view: PlayerPartsRef<'_>) -> KeptPlayer {
    KeptPlayer {
        inventory: view.items.inventory.to_vec(),
        armor: view.items.armor.clone(),
        offhand: view.items.offhand.clone(),
        equipment: view.items.equipment.clone(),
        carried: view.items.carried.clone(),
    }
}

/// Takes the commits it pushed, and any a listener's left, off the stack when it ends, however it ends.
struct Telling<'a, 'g> {
    game: &'a mut crate::game::ServerGame<'g>,
    from: usize,
}

impl Drop for Telling<'_, '_> {
    fn drop(&mut self) {
        self.game.transactions.committing.truncate(self.from);
    }
}

/// One level's share of a root commit: what finalizing settled and what publication has already done.
struct LevelRun {
    key: LevelKey,
    blocks: indexmap::IndexMap<Pos, KeptBlock, FxBuild>, // ORDER: first-write replay order (no vanilla field)
    now: FxHashMap<Pos, BlockStateId>,                   // LOOKUP
    absent: FxHashSet<Pos>,                              // LOOKUP
    detached: FxHashMap<Pos, RemovedRow>,                // LOOKUP
    clean_groups: Vec<(Pos, ConnectionCell)>,
    cells: FxHashSet<Pos>,                                // LOOKUP
    told: FxHashSet<Result<Pos, Pos>>,                    // LOOKUP
    told_silent: FxHashSet<Pos>,                          // LOOKUP
    told_holders: FxHashSet<(BlockEntityIdentity, bool)>, // LOOKUP
    biome_columns: FxHashSet<(i32, i32)>,                 // LOOKUP
}

impl LevelRun {
    fn new(key: LevelKey) -> Self {
        Self {
            key,
            blocks: Default::default(),
            now: Default::default(),
            absent: Default::default(),
            detached: Default::default(),
            clean_groups: Vec::new(),
            cells: FxHashSet::default(),
            told: FxHashSet::default(),
            told_silent: FxHashSet::default(),
            told_holders: FxHashSet::default(),
            biome_columns: FxHashSet::default(),
        }
    }
}

/// What an abort restores of one body, by its id in its level.
#[derive(Default)]
struct BodyRows {
    equipment: Option<KeptEquipment>,
    effects: Option<KeptMobEffects>,
    modifiers: Vec<sunrise_sim::mobs::finalize::EffectModifierUndo>,
    changes: Option<sunrise_sim::living_attributes::ModifierChanges>,
    slots: Option<sunrise_gameplay_common::game::transactions::KeptEntitySlots>,
    length: Option<usize>,
    health: Option<KeptMobHealth>,
}

/// What restoring one level's storage left for the steps after it.
struct Restored {
    key: LevelKey,
    reshaped: Vec<Pos>,
    gone: Vec<u32>,
    slot_resets: Vec<u32>,
    rebind_boats: Vec<(EntityKey, u32)>,
}

fn has_body(level: &sunrise_gameplay_common::game::CommonLevel, id: u32) -> bool {
    let Some(key) = entity_key_of(&level.store, id) else {
        return false;
    };
    let bodies = &level.bodies;
    bodies.mobs.contains(key)
        || bodies.armor_stands.contains(key)
        || bodies.carts.contains(key)
        || bodies.boats.contains(key)
}

/// The attachment lifetime of the resident body wire id `id` names in `level`.
fn resident_lifetime(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    id: u32,
) -> Option<&mut sunrise_mod_runtime::attachments::AttachmentLifetime> {
    let key = entity_key_of(&level.store, id)?;
    let family = store_family(level.store.base(key)?.kind)?;
    level.bodies.attachment_lifetime_mut(family, key)
}

/// The mob body wire id `id` names in `level`; `live` skips one flagged removed.
fn mob_mut(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    id: u32,
    live: bool,
) -> Option<&mut Mob> {
    let key = entity_key_of(&level.store, id)?;
    if live && level.store.base(key).is_none_or(|b| b.is_removed()) {
        return None;
    }
    level.bodies.mobs.get_mut(key)
}

fn find_released_death_for_key(
    persist: &sunrise_gameplay_common::game::entity_memory::EntityMemory,
    key: EntityKey,
    id: u32,
) -> Option<&ReleasedDeath> {
    persist
        .released_deaths
        .iter()
        .rev()
        .find(|entry| entry.key == key && entry.id == id)
}

fn apply_body_rows(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    catalog: &Arc<sunrise_world::attributes::entity::Catalog>,
    id: u32,
    rows: BodyRows,
    health: &mut Vec<(EntityKey, f32, SyncBits)>,
    boat_loot: &mut Vec<(EntityKey, Option<sunrise_sim::save::PendingContainerLoot>)>,
) {
    if let Some(kept) = rows.equipment {
        match kept {
            KeptEquipment::Mob { slots, gear } => {
                if let Some(mob) = mob_mut(level, id, true) {
                    mob.extra.equipment = *slots;
                    mob.extra.gear = gear;
                }
            }
            KeptEquipment::Stand(slots) => {
                if let Some(stand) = entity_key_of(&level.store, id)
                    .and_then(|key| level.bodies.armor_stands.get_mut(key))
                {
                    stand.equipment = *slots;
                }
            }
        }
    }
    if let Some(kept) = rows.effects
        && let Some(mob) = mob_mut(level, id, false)
    {
        mob.restore_effects_snapshot(kept.active);
        mob.extra.effect_chains = kept.chains;
        mob.extra.ambient_effects = kept.ambient;
        mob.extra.hidden_effects = kept.hidden;
        mob.effects_dirty = kept.dirty;
    }
    for undo in rows.modifiers {
        if let Some(mob) = mob_mut(level, id, false) {
            undo.restore(mob);
        }
    }
    if let Some(changes) = rows.changes
        && let Some(mob) = mob_mut(level, id, true)
    {
        super::living_attributes::undo_mob_modifiers(catalog, mob, changes);
    }
    if let Some(kept) = rows.slots {
        crate::game::entity_server::raw_entity_slots_mut(
            level,
            id,
            Some(boat_loot),
            |slots, loot| {
                for (slot, kept) in slots.iter_mut().zip(kept.slots) {
                    *slot = kept;
                }
                *loot = kept.loot;
            },
        );
    }
    if let Some(len) = rows.length
        && let Some(mob) = mob_mut(level, id, false)
    {
        mob.extra.items.truncate(len);
    }
    if let Some(kept) = rows.health
        && let Some(key) = entity_key_of(&level.store, id)
        && level.bodies.mobs.contains(key)
    {
        health.push((key, kept.health, kept.sync));
        if let Some(mob) = level.bodies.mobs.get_mut(key) {
            mob.absorption = kept.absorption;
            mob.death_time = kept.death_time;
            mob.death_canceled = kept.death_canceled;
        }
        if kept.processed {
            level.bodies.ensure_living_mut(key).died = true;
        } else if let Some(cold) = level.bodies.living_mut(key) {
            cold.died = false;
        }
        for entry in &mut level.persist.released_deaths {
            if entry.key == key && entry.id == id {
                entry.died = kept.processed;
            }
        }
    }
}

fn write_restored_health(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    directory: &mut sunrise_sim::store::owner::ServerDirectory,
    lives: &sunrise_sim::store::level_lifetime::LevelLives,
    health: &[(EntityKey, f32, SyncBits)],
) {
    if health.is_empty() {
        return;
    }
    match lives.pin(level.store.lifetime()) {
        Ok(pin) => {
            let mut edit = level.store.edit_server_direct(directory, pin);
            for &(key, value, sync) in health {
                if let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
                    && let Some(mut living) = synced.view::<LivingEntityC>()
                {
                    let _ = living.set(LivingEntityC::DATA_HEALTH_ID, value.max(0.0));
                }
                if !sync.is_empty() {
                    edit.request_sync(key, sync);
                }
            }
            drop(edit);
            if let Some(rest) = level.store.level_at_rest() {
                for &(key, _, sync) in health {
                    if let Some(current) = level.store.sync(key) {
                        let extra = current.difference(sync);
                        if !extra.is_empty() {
                            level.store.ack_sync(&rest, key, extra);
                        }
                    }
                }
            }
        }
        Err(why) => {
            log::error!(
                "Sunrise: an aborted transaction could not pin its level to restore mob health: {why}"
            );
        }
    }
}

fn write_restored_boat_loot(
    level: &mut sunrise_gameplay_common::game::CommonLevel,
    directory: &mut sunrise_sim::store::owner::ServerDirectory,
    lives: &sunrise_sim::store::level_lifetime::LevelLives,
    boat_loot: &[(EntityKey, Option<sunrise_sim::save::PendingContainerLoot>)],
) {
    if boat_loot.is_empty() {
        return;
    }
    match lives.pin(level.store.lifetime()) {
        Ok(pin) => {
            let mut edit = level.store.edit_server_direct(directory, pin);
            for (key, loot) in boat_loot {
                let _ = edit.mutate_raw(*key, |slot| {
                    if let Some(sunrise_core::nbt::Tag::Compound(map)) = slot {
                        map.remove(&"LootTable".into());
                        map.remove(&"LootTableSeed".into());
                        if let Some(loot) = loot {
                            map.insert("LootTable".into(), loot.table.clone());
                            if let Some(seed) = &loot.seed {
                                map.insert("LootTableSeed".into(), seed.clone());
                            }
                        }
                    }
                });
            }
        }
        Err(why) => {
            log::error!(
                "Sunrise: an aborted transaction could not pin its level to restore boat loot: {why}"
            );
        }
    }
}

fn restore_energy_only(world: &mut World, entries: &mut FxHashMap<Pos, KeptEnergy>) {
    if entries.is_empty() {
        return;
    }
    let key = crate::game::server_side::machines::native_energy::energy_nbt_key();
    for (pos, kept) in entries.drain() {
        if world.block_entities.generation(&pos) != kept.generation {
            continue;
        }
        if let Some(BlockEntity::Mod(m)) = world.block_entities.get_mut(&pos) {
            match kept.energy {
                Some(tag) => {
                    if let Some(slot) = m.nbt.get_mut(key) {
                        *slot = tag;
                    } else {
                        m.nbt.insert(key.clone(), tag);
                    }
                }
                None => {
                    m.nbt.remove(key);
                }
            }
        }
    }
}

fn reinstate(world: &mut World, pos: Pos, row: BlockEntity, generation: u64) {
    let entities = &mut world.block_entities;
    entities.remove(&pos);
    entities.insert(pos, row);
    entities.restore_generation(pos, generation);
    entities.reattach_retired(pos, generation);
}

fn block_entity_replaced(journal: &LevelJournal, world: &World, pos: Pos) -> bool {
    journal
        .block_entities
        .get(&pos)
        .is_some_and(|kept| kept.generation != world.block_entities.generation(&pos))
}

impl crate::game::ServerGame<'_> {
    /// Closes the innermost transaction: commit merges outward or settles at the root, abort restores every storage.
    pub(in crate::game) fn server_tx_close_storage_transaction(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        commit: bool,
    ) -> Option<StorageSettlement> {
        let mut frame = self.common.transactions.frames.pop()?;
        let refused = commit
            && frame.packets.is_some()
            && sunrise_sim::lan::conn::transaction_packets::Scope::refused();
        let commit = commit && !refused;
        let owned = frame.owned_scratch.take().and_then(|id| {
            frame.scratch_kept.remove(&id);
            self.common.transactions.scratch.remove(&id)
        });
        self.common
            .transactions
            .attachment_query_scopes
            .leave(frame.parent_attachment_query_scope);
        let closing = if self.common.transactions.is_empty() {
            TransactionLifecycle::RootClosing
        } else {
            TransactionLifecycle::Closing
        };
        let outer = self.common.transactions.closing.replace(closing);
        let guard = ClosingPhase::new(self, outer);
        #[cfg(any(test, feature = "test-support"))]
        guard
            .game
            .trace_storage_attempt(if commit { "commit" } else { "abort" }.into());
        guard.game.close_frame(lp, frame, commit);
        if guard.game.common.transactions.is_empty() {
            guard.game.common.score.settle_at_rest();
        }
        if commit && guard.game.common.transactions.is_empty() {
            fn coordinator<'a>(
                at: &'a mut crate::game::server_side::ServerAt<'_, '_>,
            ) -> &'a mut mod_api::__private::SnapshotJournalCoordinator {
                &mut at.g.common.transactions.snapshot_journals
            }
            mod_api::__private::drain_root_commits(
                &mut crate::game::server_side::ServerAt {
                    g: &mut *guard.game,
                    lp: &mut *lp,
                },
                coordinator,
            );
        }
        Some(if commit {
            StorageSettlement::Committed(owned)
        } else if refused {
            StorageSettlement::Refused
        } else {
            StorageSettlement::Aborted
        })
    }

    /// What closing `frame` does, with the closing phase already set and the frame off the stack.
    fn close_frame(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut frame: Box<Frame>,
        commit: bool,
    ) {
        let living_undo = self.common.transactions.take_living_undo(frame.frame);
        if let Some(scope) = frame.packets.take()
            && commit
            && let Some(packets) = scope.finish()
        {
            frame.captured_packets.push(packets);
        }
        let root = self.common.transactions.is_empty();
        if commit {
            self.common.score.commit_frame();
        }
        if frame.is_lightweight() && living_undo.is_none() {
            if commit {
                self.common
                    .transactions
                    .close_retained_originals(frame.frame, true);
                if let Some(outer) = self.common.transactions.last_mut() {
                    outer.levels.merge_child(&mut frame.levels);
                    outer.armed_caches.append(&mut frame.armed_caches);
                } else {
                    for journal in frame.levels.iter_mut() {
                        let key = journal.key;
                        if let Some(PhysicalLevel { level, .. }) =
                            self.server.levels.0.physical_level(lp, key)
                        {
                            for (pos, _) in journal.energy_only.drain() {
                                level.world.modified.insert((pos.0 >> 4, pos.2 >> 4));
                            }
                        }
                    }
                    let keys: Vec<LevelKey> = frame.levels.iter().map(|j| j.key).collect();
                    self.retire_levels(lp, &keys);
                }
                frame.armed_caches.clear();
                self.common.transactions.recycle_frame(frame);
                return;
            }
            self.common.score.abort_frame(None);
            self.common
                .transactions
                .close_retained_originals(frame.frame, false);
            for journal in frame.levels.iter_mut() {
                let key = journal.key;
                if let Some(PhysicalLevel { level, .. }) =
                    self.server.levels.0.physical_level(lp, key)
                {
                    restore_energy_only(&mut level.world, &mut journal.energy_only);
                }
            }
            self.expire_armed_caches(&mut frame.armed_caches);
            if root {
                let keys: Vec<LevelKey> = frame.levels.iter().map(|j| j.key).collect();
                self.retire_levels(lp, &keys);
            }
            frame.levels.recycle_all();
            self.common.transactions.recycle_frame(frame);
            return;
        }
        let mut frame = frame;
        self.common
            .transactions
            .close_retained_originals(frame.frame, commit);
        let mut merchant_corrections = std::mem::take(&mut frame.trades.refused_clicks);
        if !commit {
            merchant_corrections.append(&mut frame.trades.correct_on_abort);
        }
        let mount_replies = std::mem::take(&mut frame.mount_replies);
        let departed = std::mem::take(&mut frame.departed);
        let snapshot_journals = std::mem::take(&mut frame.snapshot_journals);
        let snapshot_panic = match (commit, root) {
            (true, false) => {
                self.merge_into_outer(lp, *frame, living_undo);
                if let Some(outer) = self.common.transactions.last_mut() {
                    outer.snapshot_journals.merge_child(snapshot_journals);
                }
                None
            }
            (true, true) => {
                drop(living_undo);
                self.server_root_commit(lp, frame);
                self.common
                    .transactions
                    .snapshot_journals
                    .enqueue_root_commit(snapshot_journals);
                None
            }
            (false, _) => self.server_roll_back(lp, frame, root, snapshot_journals, living_undo),
        };
        self.common.close_departures(departed);
        if let Some(outer) = self.common.transactions.last_mut() {
            outer.trades.refused_clicks.extend(merchant_corrections);
        } else {
            for (conn, window) in merchant_corrections {
                self.resend_merchant_take(lp, conn, window);
            }
        }
        self.settle_mount_replies(lp, mount_replies);
        mod_api::__private::resume_settlement_panic(snapshot_panic);
    }

    /// A nested commit: every first image of the child stays older than the parent's later ones, so the parent keeps its own.
    fn merge_into_outer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut child: Frame,
        living_undo: Option<LivingUndoFrame>,
    ) {
        let mut nested_commits = Vec::new();
        if let Some(outer) = self.common.transactions.frames.last() {
            for journal in child.levels.iter_mut() {
                if journal.store_scope_open
                    && outer
                        .levels
                        .get(journal.key)
                        .is_some_and(|parent| parent.store_scope_open)
                {
                    journal.store_scope_open = false;
                    nested_commits.push(journal.key);
                }
            }
        }
        for key in nested_commits {
            if let Some((PhysicalLevel { level, .. }, directory, _)) =
                self.server.levels.0.physical_level_edit(lp, key)
            {
                let outcome = level.store.commit_host_scope(directory);
                debug_assert!(
                    matches!(
                        outcome,
                        Some(sunrise_sim::store::journal::CommitOutcome::Nested)
                    ),
                    "nested host commit must settle a nested store scope"
                );
            } else {
                debug_assert!(false, "a transaction kept a level that no longer resolves");
                log::error!(
                    "Sunrise: a level left a nested transaction before its store scope committed"
                );
            }
        }
        let transactions = &mut self.common.transactions;
        let Some(outer) = transactions.frames.last_mut() else {
            return;
        };
        outer.levels.merge_child(&mut child.levels);
        for (id, kept) in child.scratch_kept {
            if transactions.scratch.contains_key(&id) {
                outer.scratch_kept.entry(id).or_insert(kept);
            }
        }
        outer.actions.merge(child.actions);
        outer.trades.merge(child.trades);
        if outer.rand_sequences.is_none() {
            outer.rand_sequences = child.rand_sequences;
        }
        for (owner, kept) in child.players {
            outer.players.entry(owner).or_insert(kept);
        }
        for (body, kept) in child.player_health {
            outer.player_health.entry(body).or_insert(kept);
        }
        for (body, kept) in child.player_attachments {
            outer.player_attachments.entry(body).or_insert(kept);
        }
        if outer.board.is_none() {
            outer.board = child.board;
        }
        for (key, kept) in child.stations {
            outer.stations.entry(key).or_insert(kept);
        }
        for (owner, kept) in child.ender_items {
            outer.ender_items.entry(owner).or_insert(kept);
        }
        for (owner, kept) in child.player_extra {
            outer.player_extra.entry(owner).or_insert(kept);
        }
        for (owner, kept) in child.player_books {
            outer.player_books.entry(owner).or_insert(kept);
        }
        for (player, kept) in child.menus {
            outer.menus.entry(player).or_insert(kept);
        }
        for (generation, kept) in child.menu_clicks {
            outer.menu_clicks.entry(generation).or_insert(kept);
        }
        for (window, kept) in child.mount_drags {
            outer.mount_drags.entry(window).or_insert(kept);
        }
        for (generation, kept) in child.native_menu_slots {
            outer.native_menu_slots.entry(generation).or_insert(kept);
        }
        outer.menu_data.extend(child.menu_data);
        outer.captured_packets.extend(child.captured_packets);
        for (id, kept) in child.travelled {
            outer.travelled.entry(id).or_insert(kept);
        }
        for (id, arrived) in child.travelled_ids {
            outer.travelled_ids.entry(id).or_insert(arrived);
        }
        for (id, slot) in child.in_flight {
            outer.in_flight.entry(id).or_insert(slot);
        }
        outer.save_gate = outer.save_gate.take().or(child.save_gate);
        outer.new_maps.append(&mut child.new_maps);
        outer.after.append(&mut child.after);
        outer.armed_caches.append(&mut child.armed_caches);
        let outer_frame = outer.frame;
        if let Some(child_living) = living_undo {
            transactions.merge_living_undo_into(outer_frame, child_living);
        }
    }

    /// Capability caches armed inside an aborted frame must not answer from its tentative state again.
    fn expire_armed_caches(&mut self, armed: &mut Vec<Arc<std::sync::atomic::AtomicBool>>) {
        for flag in armed.drain(..) {
            flag.store(false, Ordering::Release);
        }
        let transactions = &mut self.common.transactions;
        transactions.abort_epoch = transactions.abort_epoch.wrapping_add(1);
    }

    /// Publishes the retired attachment maps of each level nothing references any more, held ones included.
    fn retire_levels(&mut self, lp: &mut crate::game::server_side::ServerTurn, keys: &[LevelKey]) {
        let installed = LevelKey::of(&lp.common.lv);
        let held = self.common.transactions.held.clone();
        let all = keys.iter().copied().chain(held);
        for key in all.chain(std::iter::once(installed)) {
            self.retire_level(lp, key);
        }
    }

    fn retire_level(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: LevelKey) {
        let transactions = &mut self.common.transactions;
        if transactions.committing_in(key).is_some()
            || transactions
                .open_frames()
                .any(|frame| frame.levels.get(key).is_some())
        {
            return;
        }
        transactions.release_hold(key);
        if let Some(PhysicalLevel { level, .. }) = self.server.levels.0.physical_level(lp, key) {
            level.world.block_entities.publish_retirement();
        }
    }

    /// An unseeded pot loot table may draw from either the level or a named stream.
    pub(in crate::game) fn journal_block_loot_random(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.journal_level_random(lp);
        if let Some(frame) = self.common.transactions.last_mut() {
            frame
                .rand_sequences
                .get_or_insert_with(|| self.server.rand_sequences.clone());
        }
    }

    /// Keeps the block entity at `pos` as it is, with its attachments and a hopper's cooldown, if a transaction is open.
    pub(in crate::game) fn server_tx_journal_block_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
        let key = LevelKey::of(&lp.common.lv);
        let Some(journal) = self.common.transactions.level_mut(key) else {
            return;
        };
        journal
            .block_entities
            .entry(pos)
            .or_insert_with(|| Kept::capture(&lp.common.lv.world, &lp.lv.hoppers, pos));
    }

    /// Keeps `holder`'s attachment map as it is, if a transaction is open and hasn't yet.
    pub(in crate::game) fn journal_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        holder: Holder,
    ) {
        let level = LevelKey::of(&lp.common.lv);
        if let Some(frame) = self.common.transactions.last_mut() {
            frame.save_gate.get_or_insert_with(
                sunrise_gameplay_common::game::transactions::SaveGateLease::enter,
            );
        }
        let chunk = match holder {
            Holder::BlockEntity([x, _, z]) => Some((x >> 4, z >> 4)),
            Holder::Chunk(chunk) => Some((chunk[0], chunk[1])),
            _ => None,
        };
        if let Some(chunk) = chunk
            && let Some(journal) = self.common.transactions.level_mut(level)
        {
            let modified = &lp.common.lv.world.modified;
            journal
                .chunk_marks
                .entry(chunk)
                .or_insert_with(|| modified.mark(chunk));
        }
        if let Holder::BlockEntity([x, y, z]) = holder {
            return self.journal_block_entity(lp, (x, y, z));
        }
        let body = match holder {
            Holder::Player(uuid) => {
                let Some(body) = self.attachment_player_body(lp, uuid) else {
                    return;
                };
                Some(body)
            }
            _ => None,
        };
        let Some(frame) = self.common.transactions.last() else {
            return;
        };
        let kept = match body {
            Some(body) => frame.player_attachments.contains_key(&body),
            None => frame
                .levels
                .get(level)
                .is_some_and(|journal| journal.attachments.contains_key(&holder)),
        };
        if kept {
            return;
        }
        let entity_bound = if let Holder::Entity(id) = holder {
            resident_lifetime(&mut lp.common.lv, id).map(|slot| slot.is_bound())
        } else {
            None
        };
        let Ok(kept) = self
            .attachment_slot(lp, holder, mod_api::AttachmentAccess::Existing)
            .map(|map| KeptAttachments {
                contents: map.clone(),
                indexed: entity_bound.unwrap_or_else(|| map.has_index_binding()),
            })
        else {
            return;
        };
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        match body {
            Some(body) => {
                frame.player_attachments.insert(body, kept);
            }
            None => {
                frame.levels.entry(level).attachments.insert(holder, kept);
            }
        }
    }

    /// Keeps the inventory of the player `uuid` names on its first write in the open frame.
    pub(in crate::game) fn server_tx_journal_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: u128,
    ) {
        self.common.transactions.note_player_write();
        let Some(key) = self.record_of_uuid(lp, uuid) else {
            return;
        };
        self.keep_record(lp, key);
    }

    /// Keeps `key`'s inventory, ender chest and saved data from wherever its record is.
    fn keep_record(&mut self, lp: &crate::game::server_side::ServerTurn, key: PlayerKey) {
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        let Some((view, data)) = record_refs(&self.server.players, lp, key) else {
            return;
        };
        frame.keep_player(key, view.ender, data.persistent.as_ref(), || {
            kept_player(view)
        });
    }

    /// The same journal for a player resolved to their own parked record at `index`.
    pub(in crate::game::server_side) fn journal_parked_player(&mut self, index: usize) {
        self.common.transactions.note_player_write();
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        let guest = &self.server.lan.as_ref().expect("resolved guest").hub.guests[index];
        let key = guest.player;
        let record = self
            .server
            .players
            .get(key)
            .expect("a parked guest's record is at rest");
        let view = record.view();
        frame.keep_player(
            key,
            view.ender,
            record.server.data.persistent.as_ref(),
            || kept_player(view),
        );
    }

    /// The same journal for the guest at `index` wherever its record is: the turn's boxes while it acts.
    pub(in crate::game) fn journal_guest_record(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        index: usize,
    ) {
        let key = self.server.lan.as_ref().expect("resolved guest").hub.guests[index].player;
        if self.server.players.actor() == Some(key) {
            self.common.transactions.note_player_write();
            self.keep_record(lp, key);
        } else {
            self.journal_parked_player(index);
        }
    }

    /// The record `key` names, from the turn while it acts, else from its slot.
    fn player_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<(
        &'a mut sunrise_gameplay_common::game::CommonPlayer,
        &'a mut crate::game::server_side::ServerPlayer,
    )> {
        if self.server.players.home(key) == Home::Turn {
            return Some((&mut *lp.common.pl, &mut *lp.pl));
        }
        let record = self.server.players.get_mut(key)?;
        Some((&mut *record.common, &mut *record.server))
    }

    /// Save the guest's inventory and current cursor wherever their turn holds them.
    pub(in crate::game::server_side) fn journal_guest_inventory(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        self.common.transactions.note_player_write();
        let Some((key, _)) = self.record_of_conn(conn) else {
            return;
        };
        if self
            .common
            .transactions
            .last()
            .is_none_or(|frame| frame.players.contains_key(&key))
        {
            return;
        }
        let Some((view, _)) = record_refs(&self.server.players, lp, key) else {
            return;
        };
        let kept = kept_player(view);
        if let Some(frame) = self.common.transactions.last_mut() {
            frame.players.insert(key, kept);
        }
    }

    /// Keeps the saved player extra NBT of the player `uuid` names on its first write.
    pub(in crate::game::server_side) fn journal_player_extra(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        uuid: u128,
    ) {
        self.common.transactions.note_player_write();
        let Some(key) = self.record_of_uuid(lp, uuid) else {
            return;
        };
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        let Some((_, data)) = record_refs(&self.server.players, lp, key) else {
            return;
        };
        frame
            .player_extra
            .entry(key)
            .or_insert_with(|| data.persistent.clone());
    }

    /// The same journal for a player resolved to their own parked record at `index`.
    pub(in crate::game::server_side) fn journal_parked_player_extra(&mut self, index: usize) {
        self.common.transactions.note_player_write();
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        let guest = &self.server.lan.as_ref().expect("resolved guest").hub.guests[index];
        let key = guest.player;
        let record = self
            .server
            .players
            .get(key)
            .expect("a parked guest's record is at rest");
        frame
            .player_extra
            .entry(key)
            .or_insert_with(|| record.server.data.persistent.clone());
    }

    pub(in crate::game) fn journal_player_book(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: mod_api::PlayerRef,
        book: &mod_api::RecipeBookTypeKey,
    ) -> bool {
        self.common.transactions.note_player_write();
        let key = self.record_of_uuid(lp, player.uuid());
        let Some(frame) = self.common.transactions.last_mut() else {
            return false;
        };
        if let Some(key) = key
            && let Some((_, data)) = record_refs(&self.server.players, lp, key)
        {
            frame
                .player_books
                .entry((key, book.clone()))
                .or_insert_with(|| (player, data.recipe_book.custom.stored(book.as_str())));
        }
        true
    }

    /// Called with the target player's body swapped in, before set_health changes it.
    pub(in crate::game) fn journal_player_health(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(body) = self.acting_record(lp) else {
            return;
        };
        let Some(frame) = self.common.transactions.last_mut() else {
            return;
        };
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        let std::collections::hash_map::Entry::Vacant(entry) = frame.player_health.entry(body)
        else {
            return;
        };
        let death = lp.pl.death;
        let guest = self.server.players.actor_conn().and_then(|conn| {
            self.server.lan.as_ref()?.hub.guest(conn)?;
            Some((conn, death.death_canceled, death.death_time))
        });
        entry.insert(KeptPlayerHealth {
            data: player.health.data.clone(),
            events_len: player.events.len(),
            dead: player.health.dead,
            guest,
        });
    }

    /// `IrrevocableGate::admit` over `affects`, a level counting as unsettled while its store journal is open or a hold pins it.
    pub(in crate::game) fn admit_irrevocable_affects(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        affects: Affects,
        require_empty_stack: bool,
    ) -> Result<(), Refusal> {
        let levels = &self.server.levels.0;
        let installed = &lp.common.lv;
        let pin_check = |instance: GateInstance| {
            let Some(at) = sunrise_sim::store::level_lifetime::LevelInstance::new(instance.0)
            else {
                return false;
            };
            let journal_open = if installed.instance_id() == instance.0 {
                installed.store.journal().is_open()
            } else {
                (levels.parked_level_by_instance(at))
                    .is_some_and(|(level, _)| level.store.journal().is_open())
            };
            journal_open || levels.lives().pins(at).is_some_and(|pins| pins > 0)
        };
        self.common
            .transactions
            .admit_irrevocable(affects, require_empty_stack, &pin_check)
    }

    /// Admits an irrevocable operation on `level` and the `shared` resources while frames may stay open.
    #[allow(dead_code)]
    pub(in crate::game) fn admit_irrevocable_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelKey,
        shared: SharedResources,
    ) -> Result<(), Refusal> {
        let affects = Affects {
            levels: vec![GateInstance(level.instance)],
            shared,
            ..Affects::default()
        };
        self.admit_irrevocable_affects(lp, affects, false)
    }

    /// Admits an irrevocable operation only with no frame open and no commit told, on `level` if any and `shared`.
    pub(in crate::game) fn admit_irrevocable_strict(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: Option<LevelKey>,
        shared: SharedResources,
    ) -> Result<(), Refusal> {
        let affects = Affects {
            levels: level
                .map(|key| vec![GateInstance(key.instance)])
                .unwrap_or_default(),
            shared,
            ..Affects::default()
        };
        self.admit_irrevocable_affects(lp, affects, true)
    }

    /// Keeps `key`'s boat body and opens the level's store journal scope on the first write in an open transaction.
    #[allow(dead_code)]
    pub(in crate::game) fn journal_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        if self.common.transactions.is_empty() {
            return;
        }
        self.ensure_host_store_scope(lp);
        let level = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common.transactions.level_mut(level)
            && !journal.boats.contains_key(&key)
            && let Some(boat) = lp.common.lv.bodies.boats.get(key)
        {
            journal.boats.insert(key, boat.clone());
        }
    }

    /// Keeps a removed boat and its live attachment lifetime so aborting the removal restores both.
    pub(in crate::game) fn journal_removed_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut boat: sunrise_gameplay_common::game::boats_common::Boat,
    ) {
        if self.common.transactions.is_empty() {
            return;
        }
        self.ensure_host_store_scope(lp);
        let level = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common.transactions.level_mut(level) {
            match journal.boats.entry(key) {
                indexmap::map::Entry::Occupied(mut slot) => {
                    if !slot.get().attachment_lifetime.is_bound()
                        && boat.attachment_lifetime.is_bound()
                    {
                        slot.get_mut().attachment_lifetime =
                            std::mem::take(&mut boat.attachment_lifetime);
                    }
                }
                indexmap::map::Entry::Vacant(slot) => {
                    slot.insert(boat);
                }
            }
        }
    }

    /// Keeps a borrowed `boat` snapshot and opens the level's store journal scope on the first write in an open transaction.
    #[allow(dead_code)]
    pub(in crate::game) fn journal_boat_snapshot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        boat: &sunrise_gameplay_common::game::boats_common::Boat,
    ) {
        if self.common.transactions.is_empty() {
            return;
        }
        self.ensure_host_store_scope(lp);
        let level = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common.transactions.level_mut(level) {
            journal.boats.entry(key).or_insert_with(|| boat.clone());
        }
    }

    /// Keeps a removed knot body and opens the level's store journal scope on the first write in an open transaction.
    pub(in crate::game) fn journal_removed_knot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        knot: sunrise_gameplay_common::leash_knot::Knot,
    ) {
        if self.common.transactions.is_empty() {
            return;
        }
        self.ensure_host_store_scope(lp);
        let level = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common.transactions.level_mut(level) {
            journal.knots.entry(key).or_insert(knot);
        }
    }

    pub(in crate::game) fn journal_living(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        if self.common.transactions.is_empty() {
            return;
        }
        let level = LevelKey::of(&lp.common.lv);
        let bodies = &lp.common.lv.bodies;
        self.common
            .transactions
            .journal_living_cold(level, key, || bodies.snapshot_living(key));
    }

    pub(in crate::game) fn journal_released_deaths(&mut self, lp: &mut ServerTurn) {
        if self.common.transactions.is_empty() {
            return;
        }
        let level = LevelKey::of(&lp.common.lv);
        let released = &lp.common.lv.persist.released_deaths;
        self.common
            .transactions
            .journal_released_deaths(level, || released.clone());
    }

    pub(in crate::game) fn edit_living<R>(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        f: impl FnOnce(&mut LivingCold) -> R,
    ) -> R {
        self.journal_living(lp, key);
        f(lp.common.lv.bodies.ensure_living_mut(key))
    }

    pub(in crate::game) fn latch_entity_died(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) -> bool {
        if lp.common.lv.bodies.living(key).is_some_and(|c| c.died) {
            return false;
        }
        self.edit_living(lp, key, |c| c.died = true);
        true
    }

    pub(in crate::game) fn entity_died(&self, lp: &ServerTurn, id: u32) -> bool {
        if let Some(key) = resident_memory::resolve_entity_key(&lp.common.lv.store, id) {
            if let Some(cold) = lp.common.lv.bodies.living(key) {
                return cold.died;
            }
            return find_released_death_for_key(&lp.common.lv.persist, key, id)
                .is_some_and(|r| r.died);
        }
        lp.common
            .lv
            .persist
            .find_released_death(id)
            .is_some_and(|r| r.died)
    }

    pub(in crate::game) fn release_living_departure(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        id: u32,
    ) {
        let Some(cold) = lp.common.lv.bodies.living(key) else {
            return;
        };
        if !(cold.died
            || cold.credit.is_some()
            || cold.lead_killer.is_some()
            || cold.love.is_some())
        {
            return;
        }
        let record = ReleasedDeath {
            level: lp.common.lv.store.instance(),
            key,
            id,
            died: cold.died,
            credit: cold.credit,
            lead_killer: cold.lead_killer,
            love: cold.love,
        };
        self.journal_released_deaths(lp);
        lp.common.lv.persist.record_released_death(record);
    }

    pub(in crate::game) fn living_credit(&self, lp: &ServerTurn, id: u32) -> Option<PlayerCredit> {
        if let Some(key) = resident_memory::resolve_entity_key(&lp.common.lv.store, id) {
            if let Some(cold) = lp.common.lv.bodies.living(key) {
                return cold.credit;
            }
            return find_released_death_for_key(&lp.common.lv.persist, key, id)
                .and_then(|r| r.credit);
        }
        lp.common
            .lv
            .persist
            .find_released_death(id)
            .and_then(|r| r.credit)
    }

    pub(in crate::game) fn set_living_credit(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        credit: Option<PlayerCredit>,
    ) {
        if credit.is_none() && lp.common.lv.bodies.living(key).is_none() {
            return;
        }
        if lp
            .common
            .lv
            .bodies
            .living(key)
            .is_some_and(|c| c.credit.map(|p| p.0) == credit.map(|p| p.0))
        {
            return;
        }
        self.edit_living(lp, key, |c| c.credit = credit);
    }

    #[cfg(test)]
    pub(in crate::game) fn living_lead_killer(
        &self,
        lp: &ServerTurn,
        id: u32,
    ) -> Option<(u128, Dim)> {
        if let Some(key) = resident_memory::resolve_entity_key(&lp.common.lv.store, id) {
            if let Some(cold) = lp.common.lv.bodies.living(key) {
                return cold.lead_killer;
            }
            return find_released_death_for_key(&lp.common.lv.persist, key, id)
                .and_then(|r| r.lead_killer);
        }
        lp.common
            .lv
            .persist
            .find_released_death(id)
            .and_then(|r| r.lead_killer)
    }

    pub(in crate::game) fn set_living_lead_killer(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        killer: Option<(u128, Dim)>,
    ) {
        if killer.is_none() && lp.common.lv.bodies.living(key).is_none() {
            return;
        }
        if lp
            .common
            .lv
            .bodies
            .living(key)
            .is_some_and(|c| c.lead_killer == killer)
        {
            return;
        }
        self.edit_living(lp, key, |c| c.lead_killer = killer);
    }

    pub(in crate::game) fn take_living_lead_killer(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
    ) -> Option<(u128, Dim)> {
        if let Some(key) = resident_memory::resolve_entity_key(&lp.common.lv.store, id) {
            if lp
                .common
                .lv
                .bodies
                .living(key)
                .is_some_and(|c| c.lead_killer.is_some())
            {
                let taken = self.edit_living(lp, key, |c| c.lead_killer.take());
                if lp
                    .common
                    .lv
                    .persist
                    .released_deaths
                    .iter()
                    .any(|r| r.key == key && r.id == id && r.lead_killer.is_some())
                {
                    self.journal_released_deaths(lp);
                    for r in &mut lp.common.lv.persist.released_deaths {
                        if r.key == key && r.id == id {
                            r.lead_killer = None;
                        }
                    }
                }
                return taken;
            }
            if lp.common.lv.bodies.living(key).is_some() {
                return None;
            }
            let pos = lp
                .common
                .lv
                .persist
                .released_deaths
                .iter()
                .rposition(|r| r.key == key && r.id == id)?;
            lp.common.lv.persist.released_deaths[pos].lead_killer?;
            self.journal_released_deaths(lp);
            return lp.common.lv.persist.released_deaths[pos].lead_killer.take();
        }
        let pos = lp
            .common
            .lv
            .persist
            .released_deaths
            .iter()
            .rposition(|r| r.id == id)?;
        lp.common.lv.persist.released_deaths[pos].lead_killer?;
        self.journal_released_deaths(lp);
        lp.common.lv.persist.released_deaths[pos].lead_killer.take()
    }

    pub(in crate::game) fn clear_living_died(&mut self, lp: &mut ServerTurn, id: u32) {
        let resolved = resident_memory::resolve_entity_key(&lp.common.lv.store, id);
        if let Some(key) = resolved
            && lp.common.lv.bodies.living(key).is_some_and(|c| c.died)
        {
            self.edit_living(lp, key, |c| c.died = false);
        }
        let has_released = match resolved {
            Some(key) => lp
                .common
                .lv
                .persist
                .released_deaths
                .iter()
                .any(|r| r.key == key && r.id == id && r.died),
            None => lp
                .common
                .lv
                .persist
                .released_deaths
                .iter()
                .any(|r| r.id == id && r.died),
        };
        if has_released {
            self.journal_released_deaths(lp);
            for r in &mut lp.common.lv.persist.released_deaths {
                let matches = match resolved {
                    Some(key) => r.key == key && r.id == id,
                    None => r.id == id,
                };
                if matches {
                    r.died = false;
                }
            }
        }
    }

    pub(in crate::game) fn living_love(&self, lp: &ServerTurn, id: u32) -> Option<Option<u32>> {
        if let Some(key) = resident_memory::resolve_entity_key(&lp.common.lv.store, id) {
            if let Some(cold) = lp.common.lv.bodies.living(key) {
                return cold.love;
            }
            return find_released_death_for_key(&lp.common.lv.persist, key, id)
                .and_then(|r| r.love);
        }
        lp.common
            .lv
            .persist
            .find_released_death(id)
            .and_then(|r| r.love)
    }

    pub(in crate::game) fn set_living_love(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        love: Option<Option<u32>>,
    ) {
        if love.is_none() && lp.common.lv.bodies.living(key).is_none() {
            return;
        }
        if lp
            .common
            .lv
            .bodies
            .living(key)
            .is_some_and(|c| c.love == love)
        {
            return;
        }
        self.edit_living(lp, key, |c| c.love = love);
    }

    pub(in crate::game) fn journal_mob_health(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let key = LevelKey::of(&lp.common.lv);
        if self.common.transactions.last().is_none_or(|frame| {
            frame
                .levels
                .get(key)
                .is_some_and(|journal| journal.mob_health.contains_key(&id))
        }) {
            return;
        }
        let Some(kept) = entity_key_of(&lp.common.lv.store, id).and_then(|mob_key| {
            let base = lp.common.lv.store.base(mob_key)?;
            let mob = lp.common.lv.bodies.mobs.get(mob_key)?;
            let synced = mob_synced_ref(&lp.common.lv.store, mob_key)?;
            (!base.is_removed()).then(|| {
                let sync = lp.common.lv.store.sync(mob_key).unwrap_or_default();
                let processed = lp
                    .common
                    .lv
                    .bodies
                    .living(mob_key)
                    .is_some_and(|cold| cold.died)
                    || find_released_death_for_key(&lp.common.lv.persist, mob_key, id)
                        .is_some_and(|r| r.died);
                KeptMobHealth {
                    health: synced.health(),
                    absorption: mob.absorption,
                    sync,
                    death_time: mob.death_time,
                    death_canceled: mob.death_canceled,
                    processed,
                }
            })
        }) else {
            return;
        };
        self.ensure_host_store_scope(lp);
        if let Some(journal) = self.common.transactions.level_mut(key) {
            journal.mob_health.entry(id).or_insert(kept);
        }
    }

    /// Writes one mob effect, or any active effect when `effect` is `None`, keeping the effect lists first.
    pub(in crate::game::server_side) fn mutate_mob_effects<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        effect: Option<&'static str>,
        mutate: impl FnOnce(&mut Mob, &mut MobSyncedWork) -> R,
    ) -> Option<R> {
        let key = LevelKey::of(&lp.common.lv);
        self.journal_mob_health(lp, id);
        let mob_key = entity_key_of(&lp.common.lv.store, id)?;
        let mut synced = lend_mob_synced(&lp.common.lv.store, mob_key)?;
        let mob = mob_mut(&mut lp.common.lv, id, true)?;
        let invalidation = if !self.common.transactions.is_empty() {
            self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
            let journal = self
                .common
                .transactions
                .level_mut(key)
                .expect("open transaction");
            journal
                .mob_effects
                .entry(id)
                .or_insert_with(|| KeptMobEffects {
                    active: mob.extra.effects.clone(),
                    chains: mob.extra.effect_chains.clone(),
                    ambient: mob.extra.ambient_effects.clone(),
                    hidden: mob.extra.hidden_effects.clone(),
                    dirty: mob.effects_dirty,
                });
            let modifiers = match effect {
                Some(effect) => mob.effect_modifier_undo(std::iter::once(effect)),
                None => mob.effect_modifier_undo(mob.extra.effects.iter().map(|effect| effect.id)),
            };
            if let Some(modifiers) = modifiers {
                journal.effect_modifiers.push((id, modifiers));
                super::living_attributes::modifier_invalidation_undo(
                    self.common.motion.attributes(),
                    mob,
                )
            } else {
                None
            }
        } else {
            None
        };
        let result = mutate(mob, &mut synced);
        if let Some(changes) = invalidation
            && mob.extra.live.is_invalidated()
        {
            self.common
                .transactions
                .journal_modifier_changes(key, id, changes);
        }
        self.write_back_mob(lp, mob_key, Some(&synced));
        Some(result)
    }

    /// A listed guest's record: the turn's boxes while it acts, its slot otherwise.
    pub(in crate::game) fn guest_record<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        key: sunrise_sim::lan::PlayerKey,
    ) -> PlayerPartsRef<'a> {
        if self.server.players.actor() == Some(key) {
            return turn_view(&lp.common.pl, &lp.pl);
        }
        self.server
            .players
            .view(key)
            .expect("a listed guest has a record outside its turn")
    }

    /// Keeps `player`'s menu storage as it is if a transaction is open and hasn't yet.
    pub(in crate::game) fn server_tx_journal_menus(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: mod_api::PlayerRef,
    ) {
        self.common.transactions.note_player_write();
        let Some(frame) = self.common.transactions.last() else {
            return;
        };
        let Some(g) = self.native_menu_player(lp, player) else {
            return;
        };
        let key = g.row.player;
        let window = window_guard(g.row);
        let record = self.guest_record(lp, key);
        let grid = (!frame.menus.contains_key(&key)).then(|| {
            (
                window,
                KeptMenus {
                    craft_grid: record.craft2.clone(),
                },
            )
        });
        let native = (g
            .menu
            .as_ref()
            .is_some_and(|menu| menu.slots == sunrise_sim::lan::menu::Slots::Native)
            && !frame.native_menu_slots.contains_key(&g.menu_generation))
        .then(|| (g.menu_generation, g.native_menu.clone()));
        if grid.is_none() && native.is_none() {
            return;
        }
        let ender = (!frame.ender_items.contains_key(&key)).then(|| record.ender.to_vec());
        if let Some(frame) = self.common.transactions.last_mut() {
            if let Some(grid) = grid {
                frame.menus.insert(key, grid);
            }
            if let Some((generation, slots)) = native {
                frame.native_menu_slots.insert(generation, slots);
            }
            if let Some(ender) = ender {
                frame.ender_items.insert(key, ender);
            }
        }
    }

    pub(in crate::game) fn journal_menu_click(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(guest) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
        else {
            return;
        };
        let Some(menu) = guest.menu.as_ref() else {
            return;
        };
        let generation = guest.menu_generation;
        if self
            .common
            .transactions
            .last()
            .is_none_or(|frame| frame.menu_clicks.contains_key(&generation))
        {
            return;
        }
        let owner = self.guest_menus(lp, conn);
        let kept = KeptClick {
            conn,
            drag: menu.drag.clone(),
            craft: menu.craft.clone(),
            slot_changed_seen: menu.slot_changed_seen.clone(),
            owned: owner.and_then(|owner| owner.owned_menu.clone()),
            machine: owner.and_then(|owner| owner.crafting.machine.as_ref().cloned()),
            places: owner.and_then(|owner| owner.slot_places.clone()),
        };
        if let Some(frame) = self.common.transactions.last_mut() {
            frame.menu_clicks.insert(generation, kept);
        }
    }

    /// On both commit and abort, defer a window's reply if any storage remains tentative.
    pub(in crate::game) fn settle_mount_replies(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        replies: impl IntoIterator<Item = MountClickWindow>,
    ) {
        if let Some(frame) = self.common.transactions.last_mut() {
            frame.mount_replies.extend(replies);
        } else {
            for window in replies {
                self.send_settled_mount_reply(lp, window);
            }
        }
    }

    /// Release accepted writes after source settlement, in their exact levels and only to the same storage rows; every notice is counted.
    pub(in crate::game::server_side) fn publish_quick_move_notices(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        notices: Vec<QuickMoveNotice>,
    ) {
        let mut pending = notices.into_iter();
        while let Some(QuickMoveNotice { level, holder }) = pending.next() {
            let entered = catch_unwind(AssertUnwindSafe(|| {
                self.in_level_key(lp, level, |g, lp| {
                    g.publish_holder_changed(lp, holder, false)
                })
            }));
            let outcome = match entered {
                Ok(Ok(true)) => QuickMoveNoticeOutcome::Published,
                Ok(Ok(false)) => QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::HolderReplaced),
                Ok(Err(why)) => {
                    if !matches!(why, NotEntered::Stale) {
                        log::warn!("quick-move notice skipped: {why}");
                    }
                    QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::LevelRetired)
                }
                Err(payload) => {
                    let unwound = QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::Unwound);
                    let counts = &mut self.common.transactions.quick_move_outcomes;
                    counts.record(unwound, pending.len() as u64);
                    resume_unwind(payload);
                }
            };
            self.common
                .transactions
                .quick_move_outcomes
                .record(outcome, 1);
        }
    }

    /// Whether `holder` still sits at its position, and so was notified.
    pub(in crate::game) fn publish_holder_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        holder: BlockEntityIdentity,
        silent: bool,
    ) -> bool {
        let [x, y, z] = holder.position;
        let pos = (x, y, z);
        if lp.common.lv.world.block_entities.identity(pos) != Some(holder) {
            return false;
        }
        if silent {
            self.container_changed_without_hook(lp, pos);
        } else {
            self.container_changed(lp, pos);
        }
        true
    }

    pub(in crate::game) fn server_tx_container_change_effect(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: Pos,
        holder: Option<BlockEntityIdentity>,
    ) -> After {
        let silent = !self.server.contents_changing.is_empty()
            && self.native_level_here(lp).is_some_and(|level| {
                self.contents_notice_active(level, BlockPos::new(pos.0, pos.1, pos.2))
            });
        let holder = holder.or_else(|| {
            let dispenser = &*self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(pos.0, pos.1, pos.2))
                .name
                == "minecraft:dispenser";
            if dispenser || (!silent && self.common.transactions.quick_move_notices.is_some()) {
                lp.common.lv.world.block_entities.identity(pos)
            } else {
                None
            }
        });
        if let Some(holder) = holder {
            After::ChangedHolder { holder, silent }
        } else if silent {
            After::ChangedWithoutHook(pos)
        } else {
            After::Changed(pos)
        }
    }

    pub(in crate::game) fn commit_menu_data(&mut self, journal: MenuDataJournal) {
        let Some(host) = &mut self.server.lan else {
            return;
        };
        for ((conn, generation, index), value) in journal {
            host.hub.update_guest(conn, |guest| {
                if guest.menu_generation == generation {
                    guest.set_menu_data(index, value);
                }
            });
        }
    }

    /// What the mod block entity at `pos` held before a committed transaction that kept `block_entities` and `slots`.
    pub(in crate::game) fn committed_block_items_before(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        block_entities: &indexmap::IndexMap<Pos, Kept, FxBuild>, // ORDER: first-write replay order (no vanilla field)
        slots: &FxHashMap<(Pos, usize), KeptSlot>,               // LOOKUP
        pos: Pos,
    ) -> Option<Vec<Option<ItemStack>>> {
        #[cfg(any(test, feature = "test-support"))]
        super::slot_changes::probe::snapshot();
        if let Some(kept) = block_entities.get(&pos) {
            return match kept.entity.as_ref() {
                Some(BlockEntity::Mod(entity)) => Some(entity.items.clone()),
                _ => None,
            };
        }
        let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get(&pos) else {
            return None;
        };
        let mut before = entity.items.clone();
        let mut patched = false;
        // ORDER-FREE: distinct keys, each writes its own slot
        for (&(slot_pos, slot), kept) in slots {
            if slot_pos == pos {
                if before.len() <= slot {
                    before.resize(slot + 1, None);
                }
                before[slot] = kept.stack.clone();
                patched = true;
            }
        }
        patched.then_some(before)
    }

    /// The root commit: storage is final already, so it settles metadata in every level, then publishes in order.
    fn server_root_commit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut frame: Box<Frame>,
    ) {
        let mut journals: Vec<Box<LevelJournal>> = frame.levels.drain().collect();
        let base = self.common.transactions.committing.len();
        let mut mine = Vec::new();
        for journal in &mut journals {
            if journal.lifetimes.is_empty_for_commit() {
                continue;
            }
            let lifetimes = std::mem::take(&mut journal.lifetimes);
            let removed: Vec<u32> = (lifetimes.removals.iter())
                .map(|removal| match removal {
                    entities::Removal::Mob { id, .. } => *id,
                    entities::Removal::Other(entity) | entities::Removal::Kill(entity) => {
                        entity.id().get()
                    }
                })
                .collect();
            let mut steps = entities::Step::of(lifetimes.announcements, lifetimes.removals);
            if let Some(commit) = self.common.transactions.committing_in(journal.key) {
                commit.removed.extend(removed);
                commit.queue.extend(steps);
                entities::mark_pairs(&mut commit.queue, &lifetimes.pairs);
                continue;
            }
            entities::mark_pairs(&mut steps, &lifetimes.pairs);
            mine.push(self.common.transactions.committing.len());
            self.common
                .transactions
                .committing
                .push(entities::Committing {
                    level: journal.key,
                    state: TellState::Pending,
                    removed,
                    queue: steps,
                    removing: None,
                });
        }
        let telling = Telling {
            game: self,
            from: base,
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            telling
                .game
                .commit_phases(lp, &mut frame, &mut journals, &mine)
        }));
        if let Err(payload) = outcome {
            telling.game.settle_unwound_commit(lp, &mut journals, &mine);
            drop(telling);
            resume_unwind(payload);
        }
    }

    fn commit_phases(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        frame: &mut Frame,
        journals: &mut [Box<LevelJournal>],
        mine: &[usize],
    ) {
        for tagged in &frame.after {
            if let After::MenuOpen(conn, identity, _) = &tagged.after {
                self.reserve_menu_publication(lp, *conn, *identity);
            }
        }
        let mut runs: Vec<LevelRun> = Vec::with_capacity(journals.len());
        for journal in journals.iter_mut() {
            runs.push(self.finalize_level(lp, journal));
        }
        self.finalize_bulk_edits(lp, journals, &mut frame.after);
        for (id, data) in std::mem::take(&mut frame.new_maps) {
            self.publish_map(id, data);
        }
        for packets in std::mem::take(&mut frame.captured_packets) {
            packets.publish();
        }
        self.commit_menu_data(std::mem::take(&mut frame.menu_data));

        let mut menu_lifecycle = Vec::new();
        let mut pending = Vec::new();
        let mut at = AfterAt::Global;
        for Tagged { at: next, after } in std::mem::take(&mut frame.after) {
            if next != at && !pending.is_empty() {
                let run = std::mem::take(&mut pending);
                self.run_notifications(lp, &mut runs, at, run, &mut menu_lifecycle);
            }
            at = next;
            pending.push(after);
        }
        if !pending.is_empty() {
            self.run_notifications(lp, &mut runs, at, pending, &mut menu_lifecycle);
        }

        for run in &mut runs {
            let key = run.key;
            if let Some(PhysicalLevel { level, .. }) = self.server.levels.0.physical_level(lp, key)
            {
                for (pos @ (x, y, z), was) in std::mem::take(&mut run.clean_groups) {
                    if level.world.connection_cell(x, y, z) == was
                        && let Some(log) = level.world.connection_group_log.as_mut()
                    {
                        log.remove(&pos);
                    }
                }
            }
        }
        for ((owner, book), (player, before)) in std::mem::take(&mut frame.player_books) {
            self.server_tx_run_after(lp, After::RecipeBookSettings(owner, player, book, before));
        }
        for (key, (window, kept)) in &frame.menus {
            let mut guests = self
                .server
                .lan
                .iter()
                .flat_map(|host| host.hub.guests.iter());
            let changed = guests.any(|g| {
                g.placed
                    && g.player == *key
                    && self.guest_record(lp, g.player).craft2 != &kept.craft_grid
            });
            if changed {
                self.guest_craft_result(lp, window.conn);
            }
        }
        if mod_api::__private::has_part_hook(mod_api::HookId::MenuSlotChanged) {
            let owned = std::mem::take(&mut frame.native_menu_slots);
            let mut owned_generations: Vec<_> = owned.into_iter().collect();
            owned_generations.sort_by_key(|(generation, _)| *generation);
            for (generation, before) in owned_generations {
                self.notify_owned_menu_slot_changed(lp, generation, &before);
            }
            let mut viewed: Vec<(usize, Pos)> = Vec::new();
            if let Some(host) = self.server.lan.as_ref() {
                for (index, journal) in journals.iter().enumerate() {
                    let dim = journal.key.dim.id();
                    let touched = journal.block_entities.keys().copied();
                    // ORDER-FREE: collected then sorted below
                    for pos in touched.chain(journal.slots.keys().map(|&(pos, _)| pos)) {
                        if super::slot_changes::block_menu_viewed(
                            &host.hub.guests,
                            |g| g.placed_in(dim),
                            pos,
                        ) && !viewed.contains(&(index, pos))
                        {
                            viewed.push((index, pos));
                        }
                    }
                }
            }
            viewed.sort_unstable();
            for (index, pos) in viewed {
                let journal = &journals[index];
                let (kept, slots) = (&journal.block_entities, &journal.slots);
                let notified = self.in_level_key(lp, journal.key, |game, lp| {
                    game.notify_block_menu_slot_changed(lp, pos, |game, lp| {
                        game.committed_block_items_before(lp, kept, slots, pos)
                    })
                });
                if notified.is_err() {
                    log::error!("Sunrise: a level left before its menu notice");
                }
            }
        }
        for journal in journals.iter() {
            if journal.block_entities.is_empty() {
                continue;
            }
            let kept = &journal.block_entities;
            let _ = self.in_level_key(lp, journal.key, |game, lp| {
                for (pos, kept) in kept {
                    let record = |entity: Option<&BlockEntity>| match entity {
                        Some(BlockEntity::Jukebox(j)) => j.record().cloned(),
                        _ => None,
                    };
                    let was = record(kept.entity.as_ref());
                    let now = record(lp.common.lv.world.block_entities.get(pos));
                    if was == now {
                        continue;
                    }
                    let pos = [pos.0, pos.1, pos.2];
                    if was.is_some() {
                        game.jukebox_stopped(lp, pos);
                    }
                    if now.is_some() {
                        game.jukebox_inserted(lp, pos);
                    }
                }
            });
        }
        for after in menu_lifecycle {
            self.server_tx_run_after(lp, after);
        }

        for &index in mine {
            let Some(commit) = self.common.transactions.committing.get_mut(index) else {
                break;
            };
            let key = commit.level;
            commit.state = TellState::Telling;
            if self
                .in_level_key(lp, key, |game, lp| game.tell_commit(lp, index))
                .is_err()
            {
                log::error!("Sunrise: a level left before its joins and leaves were told");
            }
            self.common.transactions.committing[index].state = TellState::Sealed;
            self.retire_level(lp, key);
        }
        let keys: Vec<LevelKey> = journals.iter().map(|journal| journal.key).collect();
        self.retire_levels(lp, &keys);
    }

    /// Settles one level's storage bookkeeping with no callback, and decides each cell's final row.
    fn finalize_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        journal: &mut LevelJournal,
    ) -> LevelRun {
        let key = journal.key;
        let mut run = LevelRun::new(key);
        run.blocks = std::mem::take(&mut journal.blocks);
        let watched = self.common.level_data.sculk_watched.clone();
        let b = self.common.res.behaviours();
        let facts = self.common.res.facts();
        let is_hopper = |state| &*facts.get(state).name == "minecraft:hopper";
        let Some((PhysicalLevel { level, server }, directory, _)) =
            self.server.levels.0.physical_level_edit(lp, key)
        else {
            log::error!("Sunrise: a level left a transaction before it committed");
            return run;
        };
        if std::mem::take(&mut journal.store_scope_open) {
            let outcome = level.store.commit_host_scope(directory);
            debug_assert!(
                outcome.is_some(),
                "root host commit expected an open store scope"
            );
        }
        let world = &mut level.world;
        for (pos, _) in journal.energy_only.drain() {
            world.modified.insert((pos.0 >> 4, pos.2 >> 4));
        }
        for chunk in journal.save_chunks.drain(..) {
            world.modified.insert(chunk);
        }
        for (pos, was) in journal.connection_groups.drain() {
            if world
                .connection_group_log
                .as_ref()
                .is_some_and(|log| !log.contains(&pos))
            {
                run.clean_groups.push((pos, was));
            }
        }
        for (&pos, kept) in &run.blocks {
            let now = world.block(pos.0, pos.1, pos.2);
            run.now.insert(pos, now);
            world.modified.insert((pos.0 >> 4, pos.2 >> 4));
            // A hopper's cooldown is the hopper's: a replacement that is no hopper does not inherit it.
            if is_hopper(kept.state) && !is_hopper(now) {
                server.hoppers.remove(&pos);
            }
            let removed = journal.removed_block_entities.remove(&pos);
            let journaled_removal = removed.is_some();
            let removed = removed.flatten();
            let Some(replay) = kept.replay else {
                continue;
            };
            let was = replay.state;
            if world.block_entities.get(&pos).is_none()
                && journaled_removal
                && journal.no_creation.contains(&pos)
            {
                run.absent.insert(pos);
            }
            let same = b.block(now) == b.block(was);
            let keeps = b.keeps_block_entity(was, now);
            let mut retired_watch: Option<WatchedWrite> = None;
            let watches = |id: u32| watched.get(id as usize).copied().unwrap_or(false);
            if same || (replay.replay_removal && keeps) {
                if let Some(RemovedRow {
                    row, generation, ..
                }) = removed
                {
                    reinstate(world, pos, *row, generation);
                }
            } else {
                if now != was && (watches(was.0) || watches(now.0)) {
                    if let Some(removed) = removed.as_ref() {
                        retired_watch = Some(WatchedWrite::from_retiring(
                            pos,
                            was.0,
                            now.0,
                            watches(was.0),
                            Some(&removed.row),
                            Some(removed.generation),
                        ));
                    } else if let Some(kept_be) = journal.block_entities.get(&pos) {
                        retired_watch = Some(WatchedWrite::from_retiring(
                            pos,
                            was.0,
                            now.0,
                            watches(was.0),
                            kept_be.entity.as_ref(),
                            kept_be.generation,
                        ));
                    }
                }
                if replay.replay_removal
                    && let Some(removed) = removed
                {
                    run.detached.insert(pos, removed);
                }
            }
            if now != was {
                let entity_old = if block_entity_replaced(journal, world, pos) {
                    now
                } else {
                    was
                };
                if let Some(write) = retired_watch {
                    let loaded = world.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4));
                    world.record_stored_write_with_entity_old(
                        pos,
                        was,
                        now,
                        entity_old,
                        false,
                        &[],
                    );
                    if loaded {
                        world.watched_writes.push(write);
                    }
                } else {
                    world.record_stored_write_with_entity_old(
                        pos, was, now, entity_old, false, &watched,
                    );
                }
            }
        }
        for at in journal.light_pending.drain(..) {
            if let Some(&i) = world.light_checks.get(&at)
                && world.light_edits.get(i).is_some_and(|edit| edit.0 == at)
            {
                continue;
            }
            let index = world.light_edits.len();
            world.light_checks.insert(at, index);
            let state = world.block(at.0, at.1, at.2).0;
            world.light_edits.push((at, state, state));
        }
        run
    }

    /// Records each bulk edit's storage bookkeeping now, so a callback that unwinds cannot skip it; what it leaves queued is only its notices.
    fn finalize_bulk_edits(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        journals: &[Box<LevelJournal>],
        after: &mut [Tagged],
    ) {
        for tagged in after {
            let (AfterAt::Level(key), After::BulkBlocks(publication, tracked, watched, _, steps)) =
                (tagged.at, &mut tagged.after)
            else {
                continue;
            };
            let Some(PhysicalLevel { level, .. }) = self.server.levels.0.physical_level(lp, key)
            else {
                log::error!("Sunrise: a level left a transaction before its bulk edit committed");
                continue;
            };
            let journal = journals.iter().find(|journal| journal.key == key);
            crate::game::server_side::block_edits::record_bulk_edit(
                &mut level.world,
                std::mem::take(publication),
                std::mem::take(tracked),
                std::mem::take(watched),
                steps,
                |world, pos| {
                    journal.is_some_and(|journal| block_entity_replaced(journal, world, pos))
                },
            );
        }
    }

    fn run_notifications(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        runs: &mut [LevelRun],
        at: AfterAt,
        afters: Vec<After>,
        menu_lifecycle: &mut Vec<After>,
    ) {
        match at {
            AfterAt::Global => {
                for after in afters {
                    match after {
                        After::MenuOpen(..) => menu_lifecycle.push(after),
                        After::MenuClick(ref reply) if reply.closes_menu() => {
                            menu_lifecycle.push(after);
                        }
                        after => self.server_tx_run_after(lp, after),
                    }
                }
            }
            AfterAt::Level(key) => {
                let Some(run) = runs.iter_mut().find(|run| run.key == key) else {
                    log::error!("Sunrise: an effect named a level its transaction never kept");
                    return;
                };
                let ran = self.in_level_key(lp, key, |game, lp| {
                    for after in afters {
                        game.notify_in_level(lp, run, after);
                    }
                });
                if ran.is_err() {
                    log::error!("Sunrise: a level left before its queued effects ran");
                }
            }
        }
    }

    /// Publishes one entry in its level, coalesced per cell as ordinary writes always were.
    fn notify_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        run: &mut LevelRun,
        after: After,
    ) {
        match after {
            After::Changed(pos) if !run.told.insert(Ok(pos)) => {}
            After::ChangedWithoutHook(pos) if !run.told_silent.insert(pos) => {}
            After::ChangedHolder { holder, silent }
                if !run.told_holders.insert((holder, silent)) => {}
            After::Biome(column) if !run.biome_columns.insert(column) => {}
            After::ConnectionCell(pos, _) => self.publish_cell_once(lp, run, pos),
            After::Block(step) => self.publish_block_step(lp, run, step),
            After::BulkBlocks(_, _, _, removed, steps) => {
                for (pos, step) in steps {
                    if step.clear_connection_group {
                        self.publish_cell_once(lp, run, pos);
                    }
                }
                self.publish_bulk_edit(lp, removed);
            }
            after => self.server_tx_run_after(lp, after),
        }
    }

    /// The publish half of a connection cell edit: its remesh and sync entry, once per cell.
    fn publish_cell_once(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        run: &mut LevelRun,
        pos: Pos,
    ) {
        if !run.cells.insert(pos) {
            return;
        }
        let world = &mut lp.common.lv.world;
        if !world.is_loaded_at(pos.0, pos.1, pos.2) {
            return;
        }
        let min_y = world.bottom_y();
        let sections = (world.top_y() - min_y) >> 4;
        world.mark_remesh_at(pos.0, pos.1, pos.2, min_y, sections, false);
        if let Some(log) = world.connection_group_log.as_mut() {
            log.insert(pos);
        }
    }

    /// The post-state half of `Level.setBlock` for one cell storage already holds in its final state.
    fn publish_block_step(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        run: &mut LevelRun,
        step: BlockStep,
    ) {
        let pos = step.pos;
        if !run.told.insert(Err(pos)) {
            if step.replay.clear_connection_group {
                self.publish_cell_once(lp, run, pos);
            }
            return;
        }
        let Some(BlockReplay {
            state: was,
            flags,
            level_host,
            clear_connection_group,
            ..
        }) = run.blocks.get(&pos).and_then(|kept| kept.replay)
        else {
            return;
        };
        let Some(&now) = run.now.get(&pos) else {
            return;
        };
        let detached = run.detached.remove(&pos);
        let absent = run.absent.contains(&pos);
        if clear_connection_group {
            self.publish_cell_once(lp, run, pos);
        }
        if now == was && detached.is_none() {
            return;
        }
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        let removal_runs =
            flags & sunrise_world::level::flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0;
        let mut removal_updates = None;
        if let Some(mut removed) = detached
            && removal_runs
        {
            self.ensure_stateful_entity_table(lp);
            let (updates, spawns, orbs) = self.with_level_access(lp, false, |_, level, _| {
                let spawn_start = level.spill.spawns.len();
                let orb_start = level.spill.orbs.len();
                let pre = level.pre_remove_detached(at, was, true, &mut removed);
                let updates = level.finish_remove_detached(at, was, pre, removed);
                let spawns = level.spill.spawns.split_off(spawn_start);
                let orbs = level.spill.orbs.split_off(orb_start);
                (updates, spawns, orbs)
            });
            removal_updates = Some(updates);
            self.publish_removal_spawns(lp, spawns, orbs);
        }
        self.with_level(lp, |b, level, ticks| {
            let changed = b.publish_committed_block(
                level,
                ticks,
                at,
                was,
                now,
                flags,
                removal_updates.unwrap_or(0),
                |level, at, state| {
                    if !absent {
                        level.ensure_block_entity(at, state);
                    }
                },
            );
            if level_host && changed && !absent && level.world.block_entities.get(&pos).is_none() {
                level.finish_native_block([pos.0, pos.1, pos.2], was, now, true);
            }
        });
        let _ = self.server_process_level_events(lp);
    }

    /// A panic in the notifications leaves storage committed: finish the removals and retirement the tell still owed.
    fn settle_unwound_commit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        journals: &mut [Box<LevelJournal>],
        mine: &[usize],
    ) {
        for journal in journals.iter_mut() {
            if std::mem::take(&mut journal.store_scope_open)
                && let Some((PhysicalLevel { level, .. }, directory, _)) =
                    self.server.levels.0.physical_level_edit(lp, journal.key)
            {
                let _ = level.store.commit_host_scope(directory);
            }
        }
        let mut owed: Vec<(usize, LevelKey, Vec<entities::Removal>, Vec<u32>)> = Vec::new();
        for &index in mine {
            let Some(commit) = self.common.transactions.committing.get_mut(index) else {
                continue;
            };
            if commit.state == TellState::Sealed {
                continue;
            }
            let mut removals = Vec::new();
            for step in &mut commit.queue {
                if let entities::Step::Remove(held) = step {
                    removals.append(held);
                }
            }
            commit.state = TellState::Sealed;
            owed.push((index, commit.level, removals, commit.removed.clone()));
        }
        for (index, key, removals, removed) in owed {
            let resolved = self.in_level_key(lp, key, |game, lp| {
                let filing =
                    catch_unwind(AssertUnwindSafe(|| game.file_unwound_joins(lp, &removed)));
                if filing.is_err() {
                    log::error!("Sunrise: joins could not be filed after a commit unwound");
                }
                let named = removals.iter().filter_map(|removal| match *removal {
                    entities::Removal::Mob { .. } => None,
                    entities::Removal::Other(entity) | entities::Removal::Kill(entity) => {
                        Some(entity)
                    }
                });
                let mut targets = Vec::<Target>::new();
                for entity in named {
                    // As delivery does, so a removal the commit still owed reads as present while it resolves.
                    let outer = game.set_removing(index, Some(entity.id().get()));
                    targets.extend(game.native_entity_target(lp, entity));
                    game.set_removing(index, outer);
                }
                targets
            });
            if resolved.is_err() {
                log::error!("Sunrise: a level left before its unwound commit settled");
            }
            if (removals.iter()).any(|removal| matches!(removal, entities::Removal::Kill(_))) {
                log::error!("Sunrise: a kill was settled as a removal while a commit unwound");
            }
            let mobs = removals.iter().filter_map(|removal| match removal {
                entities::Removal::Mob { id, .. } => Some(Target::Mob(*id)),
                _ => None,
            });
            let targets: Vec<Target> = mobs.chain(resolved.into_iter().flatten()).collect();
            let mut gone = Vec::new();
            if let Some((PhysicalLevel { level, .. }, directory, lives)) =
                self.server.levels.0.physical_level_edit(lp, key)
            {
                let mob_keys: Vec<_> = (targets.iter())
                    .filter_map(|target| match *target {
                        Target::Mob(id) => entity_key_of(&level.store, id),
                        _ => None,
                    })
                    .collect();
                let mut pending_targets = Vec::new();
                for target in &targets {
                    match *target {
                        Target::Mob(_)
                        | Target::Player
                        | Target::Guest(_)
                        | Target::DragonPart(_) => {}
                        target => {
                            let target_key =
                                resident_memory::resolve_target_key(&level.store, &target);
                            pending_targets.push((target, target_key));
                        }
                    }
                }
                if !mob_keys.is_empty() || !pending_targets.is_empty() {
                    match lives.pin(level.store.lifetime()) {
                        Ok(pin) => {
                            let mut edit = level.store.edit_server_direct(directory, pin);
                            for &mob_key in &mob_keys {
                                edit.remove(mob_key, RemovalReason::Discarded);
                            }
                            for &(target, target_key) in &pending_targets {
                                resident_memory::mark_removal_pending(
                                    &mut edit,
                                    &mut level.persist,
                                    target,
                                    target_key,
                                );
                            }
                            drop(edit);
                            for mob_key in mob_keys {
                                level.bodies.remove(Family::Mob, mob_key);
                            }
                        }
                        Err(why) => {
                            log::error!(
                                "Sunrise: an unwound commit could not pin its level: {why}"
                            );
                            for (target, target_key) in pending_targets {
                                level.persist.push_removal(target, target_key);
                            }
                        }
                    }
                }
                for target in targets {
                    if let Target::Mob(id) = target {
                        super::persist::forget_entity_in_level(level, id);
                        gone.push(id);
                    }
                }
            }
            for id in gone {
                self.forget_entity_globals(id);
            }
        }
        log::error!("Sunrise: a transaction commit unwound; hooks it still owed were dropped");
        let keys: Vec<LevelKey> = journals.iter().map(|journal| journal.key).collect();
        self.retire_levels(lp, &keys);
    }

    /// The abort: every level's storage goes back through its own owner, with no callback, then the shapes are told.
    fn server_roll_back(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut frame: Box<Frame>,
        root: bool,
        snapshot_journals: mod_api::__private::SnapshotJournalFrame,
        living_undo: Option<LivingUndoFrame>,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        self.common.roll_back_in_flight(&mut frame);
        self.common
            .scratch_roll_back(std::mem::take(&mut frame.scratch_kept));
        frame.after.clear();
        let mut journals: Vec<Box<LevelJournal>> = frame.levels.drain().collect();
        let mut carried = Vec::new();
        let mut restored = Vec::with_capacity(journals.len());
        for journal in &mut journals {
            restored.push(self.restore_level(lp, journal, &frame.travelled_ids, &mut carried));
        }
        if let Some(undo) = living_undo {
            self.restore_living_undo(lp, undo);
        }
        let gone: Vec<u32> = restored
            .iter()
            .flat_map(|r| r.gone.iter().copied())
            .collect();
        (self.common.native_lifecycle.pending_item_spawns).retain(|spawn| !gone.contains(&spawn.0));
        for &id in gone.iter().filter(|&&id| id != 0) {
            self.forget_entity_globals(id);
        }
        let catalog = self.common.motion.attributes().clone();
        for (target, id, rows) in carried {
            if let Some((PhysicalLevel { level, .. }, directory, lives)) =
                self.server.levels.0.physical_level_edit(lp, target)
            {
                let mut health = Vec::new();
                let mut boat_loot = Vec::new();
                apply_body_rows(level, &catalog, id, rows, &mut health, &mut boat_loot);
                write_restored_health(level, directory, lives, &health);
                write_restored_boat_loot(level, directory, lives, &boat_loot);
            }
        }
        for (journal, out) in journals.iter_mut().zip(&mut restored) {
            self.restore_level_attachments(lp, journal, out);
        }
        self.restore_global(lp, &mut frame);
        self.common
            .restore_travelled(std::mem::take(&mut frame.travelled));
        let snapshot_panic = snapshot_journals.abort();
        self.expire_armed_caches(&mut frame.armed_caches);
        let shapes = catch_unwind(AssertUnwindSafe(|| {
            for out in &restored {
                if out.reshaped.is_empty() {
                    continue;
                }
                let reshaped = out.reshaped.clone();
                let told = self.in_level_key(lp, out.key, |game, lp| {
                    for pos in reshaped {
                        let at = BlockPos::new(pos.0, pos.1, pos.2);
                        let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
                        game.with_level(lp, |b, level, ticks| {
                            let block = b.block(state);
                            b.update_neighbors_at(level, ticks, at, block);
                        });
                    }
                });
                if told.is_err() {
                    log::error!("Sunrise: a level left before its restored shapes were told");
                }
            }
        }));
        if root {
            let keys: Vec<LevelKey> = restored.iter().map(|out| out.key).collect();
            self.retire_levels(lp, &keys);
        }
        match shapes {
            Ok(()) => snapshot_panic,
            Err(payload) => Some(payload),
        }
    }

    fn restore_living_undo(&mut self, lp: &mut ServerTurn, undo: LivingUndoFrame) {
        for ((level_key, entity_key), was) in undo.living {
            if let Some(PhysicalLevel { level, .. }) =
                self.server.levels.0.physical_level(lp, level_key)
            {
                match was {
                    Some(living) => {
                        if level.store.base(entity_key).is_some()
                            || level.bodies.living(entity_key).is_some()
                        {
                            level.bodies.restore_living(entity_key, Some(living));
                        }
                    }
                    None => {
                        level.bodies.restore_living(entity_key, None);
                    }
                }
            }
        }
        for (level_key, released) in undo.released_deaths {
            if let Some(PhysicalLevel { level, .. }) =
                self.server.levels.0.physical_level(lp, level_key)
            {
                level.persist.released_deaths = released;
            }
        }
    }

    /// Puts one level's storage back through its owner: no callback, no level switch, no journal.
    fn restore_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        journal: &mut LevelJournal,
        travelled_ids: &HashMap<u32, (LevelKey, u32)>,
        carried: &mut Vec<(LevelKey, u32, BodyRows)>,
    ) -> Restored {
        let key = journal.key;
        let mut out = Restored {
            key,
            reshaped: Vec::new(),
            gone: Vec::new(),
            slot_resets: Vec::new(),
            rebind_boats: Vec::new(),
        };
        let catalog = self.common.motion.attributes().clone();
        let Some((PhysicalLevel { level, server, .. }, directory, lives)) =
            self.server.levels.0.physical_level_edit(lp, key)
        else {
            debug_assert!(false, "a transaction kept a level that no longer resolves");
            log::error!(
                "Sunrise: a level left a transaction before it aborted; its writes are lost"
            );
            return out;
        };
        for ((x, y, z), tag) in journal.saved_pots.drain() {
            sunrise_gameplay_common::game::spill_common::set_saved_entity(
                &mut level.world,
                [x, y, z],
                tag,
            );
        }
        fn shapes(entity: &BlockEntity) -> Option<&sunrise_level::containers::PublishedShapes> {
            match entity {
                BlockEntity::Mod(entity) => entity.shapes(),
                _ => None,
            }
        }
        for (pos, kept) in journal.block_entities.drain(..) {
            let world = &mut level.world;
            let current = world.block_entities.generation(&pos);
            let replaced = current != kept.generation;
            if replaced && current.is_some() {
                world.block_entities.remove(&pos);
            }
            if let (Some(BlockEntity::Mod(entity)), Some(fields)) =
                (&kept.entity, kept.client_update_fields)
            {
                entity.set_client_update_fields(fields);
            }
            match (kept.entity, world.block_entities.get_mut(&pos)) {
                (Some(entity), Some(now)) => {
                    if shapes(now) != shapes(&entity) {
                        out.reshaped.push(pos);
                    }
                    *now = entity;
                    world
                        .block_entities
                        .restore_generation(pos, kept.generation.unwrap());
                }
                (Some(entity), None)
                    if replaced || journal.removed_block_entities.contains_key(&pos) =>
                {
                    if matches!(&entity, BlockEntity::Mod(entity) if entity.shapes().is_some()) {
                        out.reshaped.push(pos);
                    }
                    let entities = &mut world.block_entities;
                    let generation = kept.generation.unwrap();
                    if entities.get(&pos).is_none() {
                        entities.insert(pos, entity);
                        entities.restore_generation(pos, generation);
                        entities.reattach_retired(pos, generation);
                    }
                }
                (None, None) if replaced && let Some(taken) = kept.taken => {
                    let entities = &mut world.block_entities;
                    entities.restore_taken_lease(pos, taken);
                    entities.reattach_retired(pos, kept.generation.unwrap());
                }
                _ => {}
            }
            world
                .block_entities
                .put_back_attachments(pos, kept.generation, kept.attachments);
            match kept.name {
                Some(name) => world.block_names.insert(pos, name),
                None => world.block_names.remove(&pos),
            };
            let chunk = (pos.0 >> 4, pos.2 >> 4);
            let chunk_mark = world.modified.mark(chunk);
            world.set_block_entity_extras(pos, kept.extras);
            world.modified.restore(chunk, chunk_mark);
            if let Some(observer) = world.block_entities.identity(pos)
                && Some(observer.generation) == kept.generation
            {
                world
                    .block_entities
                    .contents_watches
                    .restore(observer, kept.contents_watches);
            }
            match kept.hopper {
                Some(hopper) => server.hoppers.insert(pos, hopper),
                None => server.hoppers.remove(&pos),
            };
        }
        restore_energy_only(&mut level.world, &mut journal.energy_only);
        // ORDER-FREE: distinct keys, each restores its own slot
        for ((pos, slot), kept) in journal.slots.drain() {
            if level.world.block_entities.generation(&pos) != kept.generation {
                continue;
            }
            if let Some(target) = level
                .world
                .block_entities
                .get_mut(&pos)
                .and_then(|entity| entity.slots_mut().get_mut(slot))
            {
                *target = kept.stack;
                #[cfg(any(test, feature = "test-support"))]
                if let Some(trace) = &self.common.transactions.trace {
                    trace
                        .lock()
                        .unwrap()
                        .push(format!("restore:{},{},{}:{slot}", pos.0, pos.1, pos.2));
                }
            }
        }
        for ((qx, qy, qz), biome) in journal.biomes.drain() {
            let bottom_quart = level.world.bottom_y() >> 2;
            if let Some(chunk) = level.world.chunks.get_mut(&(qx >> 2, qz >> 2)) {
                std::sync::Arc::make_mut(chunk).set_biome_cell(
                    qx & 3,
                    qy - bottom_quart,
                    qz & 3,
                    biome,
                );
            }
        }
        for (pos, block) in journal.blocks.drain(..) {
            level.world.set_stored(pos.0, pos.1, pos.2, block.state);
        }
        for ((x, y, z), cell) in journal.connection_groups.drain() {
            level.world.set_connection_cell_stored(x, y, z, cell);
        }
        if let Some(random) = journal.random.take() {
            *level.world.random.get_mut() = random;
        }
        for (chunk, randoms) in journal.composter_randoms.drain() {
            level
                .composter_randoms
                .entry(chunk)
                .or_default()
                .extend(randoms);
        }
        if std::mem::take(&mut journal.store_scope_open)
            && let Some(aborted) = level.store.abort_host_scope(directory)
        {
            for (entity_key, kind, id) in aborted.unwound_spawns {
                if let Some(family) = store_family(kind) {
                    level.bodies.remove(family, entity_key);
                }
                super::persist::forget_entity_in_level(level, id);
                out.gone.push(id);
            }
        }
        journal.lifetimes.removals.clear();
        for kept in journal.lifetimes.anon.drain(..) {
            level.persist.put_back_anon(kept);
        }
        let mut rows: FxHashMap<u32, BodyRows> = FxHashMap::default();
        for (id, kept) in journal.equipment.drain() {
            rows.entry(id).or_default().equipment = Some(kept);
        }
        for (id, kept) in journal.mob_effects.drain() {
            rows.entry(id).or_default().effects = Some(kept);
        }
        for (id, undo) in journal.effect_modifiers.drain(..).rev() {
            rows.entry(id).or_default().modifiers.push(undo);
        }
        for (id, changes) in journal.modifier_changes.drain() {
            rows.entry(id).or_default().changes = Some(changes);
        }
        for (id, kept) in journal.entities.drain() {
            rows.entry(id).or_default().slots = Some(kept);
        }
        for (id, len) in journal.mob_lengths.drain() {
            rows.entry(id).or_default().length = Some(len);
        }
        for (id, kept) in journal.mob_health.drain() {
            rows.entry(id).or_default().health = Some(kept);
        }
        let mut health = Vec::new();
        let mut boat_loot = Vec::new();
        for (id, body) in rows {
            if !has_body(level, id)
                && let Some(&(target, arrived)) = travelled_ids.get(&id)
            {
                carried.push((target, arrived, body));
            } else {
                apply_body_rows(level, &catalog, id, body, &mut health, &mut boat_loot);
            }
        }
        write_restored_health(level, directory, lives, &health);
        write_restored_boat_loot(level, directory, lives, &boat_loot);
        let mut velocities = Vec::new();
        for (key, kept) in journal.item_entities.drain() {
            if let Some(item) = level.bodies.items.get_mut(key) {
                if let Some(velocity) = kept.velocity {
                    velocities.push((key, velocity));
                }
                kept.restore(item);
            }
        }
        if !velocities.is_empty() {
            match lives.pin(level.store.lifetime()) {
                Ok(pin) => {
                    let mut edit = level.store.edit_server_direct(directory, pin);
                    for (key, velocity) in velocities {
                        if let Some((mut actor, _)) = edit.turn_view(key) {
                            actor.set_velocity(velocity);
                        }
                    }
                }
                Err(why) => {
                    log::error!(
                        "Sunrise: an aborted transaction could not pin its level to restore item motion: {why}"
                    );
                }
            }
        }
        for (key, kept) in journal.general_entities.drain() {
            if let Some(row) = level.bodies.general.get_mut(key) {
                if let Some(rotation) = kept.rotation {
                    row.rotation = rotation;
                }
                if let Some(fall_distance) = kept.fall_distance {
                    row.fall_distance = fall_distance;
                }
            }
        }
        for (key, kept) in journal.orbs.drain() {
            if let Some(orb) = level.bodies.orbs.get_mut(key) {
                (orb.value, orb.count, orb.age) = kept;
            }
        }
        for (key, mut boat) in journal.boats.drain(..) {
            let restored = if let Some(slot) = level.bodies.boats.get_mut(key) {
                if !boat.attachment_lifetime.is_bound() {
                    boat.attachment_lifetime = std::mem::take(&mut slot.attachment_lifetime);
                }
                *slot = boat;
                true
            } else if level.store.base(key).is_some_and(|b| !b.is_removed()) {
                level.bodies.boats.insert(key, boat);
                true
            } else {
                false
            };
            if restored && let Some(base) = level.store.base(key).filter(|b| !b.is_removed()) {
                out.rebind_boats.push((key, base.id.get()));
            }
        }
        for (key, knot) in journal.knots.drain(..) {
            if let Some(slot) = level.bodies.knots.get_mut(key) {
                *slot = knot;
            } else if level.store.base(key).is_some_and(|b| !b.is_removed()) {
                level.bodies.knots.insert(key, knot);
            }
        }
        out
    }

    /// Level-held attachment maps and chunk marks, put back after the entities that left forgot theirs.
    fn restore_level_attachments(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        journal: &mut LevelJournal,
        out: &mut Restored,
    ) {
        let key = journal.key;
        let Some(PhysicalLevel { level, .. }) = self.server.levels.0.physical_level(lp, key) else {
            return;
        };
        for (holder, kept) in journal.attachments.drain() {
            match holder {
                Holder::Entity(id) => {
                    if let Some(map) = self.common.entity_attachments.get_mut(&id) {
                        map.replace_contents(kept.contents);
                        if !kept.indexed {
                            map.unbind_index();
                            out.slot_resets.push(id);
                        }
                    }
                }
                holder => {
                    if let Ok(map) =
                        super::mod_api_host::world_attachments(&mut level.world, holder)
                    {
                        map.replace_contents(kept.contents);
                        if !kept.indexed {
                            map.unbind_index();
                        }
                    }
                }
            }
        }
        for (chunk, mark) in journal.chunk_marks.drain() {
            level.world.modified.restore(chunk, mark);
        }
        for id in std::mem::take(&mut out.slot_resets) {
            if let Some(slot) = resident_lifetime(level, id) {
                *slot = Default::default();
            }
        }
        let rebind_boats = std::mem::take(&mut out.rebind_boats);
        if !rebind_boats.is_empty() {
            let dim = level.dim();
            let epoch = self.server_level(lp, dim.id()).map(|r| r.epoch());
            if let Some(epoch) = epoch
                && let Some(PhysicalLevel { level, .. }) =
                    self.server.levels.0.physical_level(lp, key)
            {
                let index = self
                    .common
                    .attachment_indexes
                    .entry(dim)
                    .or_default()
                    .clone();
                for (entity_key, id) in rebind_boats {
                    let Some(entity_id) = mod_api::EntityId::new(id) else {
                        continue;
                    };
                    if let Some(mut map) = self.common.entity_attachments.remove(&id) {
                        if map.has_index_binding()
                            && let Some(boat) = level.bodies.boats.get_mut(entity_key)
                        {
                            let holder =
                                mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(
                                    epoch,
                                    entity_id,
                                    mod_api::Incarnation::ENTITY,
                                ));
                            boat.attachment_lifetime.bind(&mut map, &index, holder);
                        }
                        self.common.entity_attachments.insert(id, map);
                    }
                }
            }
        }
    }

    /// What an abort restores outside any level: players, menus, scoreboard, streams and the scripted journals.
    fn restore_global(&mut self, lp: &mut crate::game::server_side::ServerTurn, frame: &mut Frame) {
        for (window, drag) in std::mem::take(&mut frame.mount_drags) {
            self.restore_mount_drag(window, drag);
        }
        let mut native_menu_slots = std::mem::take(&mut frame.native_menu_slots);
        for ((conn, owner), kept) in std::mem::take(&mut frame.stations) {
            if let Some(menus) = self.guest_menus_mut(lp, conn)
                && menus.station.id() == owner
                && menus
                    .station
                    .as_ref()
                    .is_some_and(|s| s.window == kept.window)
            {
                menus.station.restore(Some(kept));
            }
        }
        let mut kept_clicks = Vec::new();
        if let Some(host) = self.server.lan.as_mut() {
            for (generation, kept) in std::mem::take(&mut frame.menu_clicks) {
                if let Some(i) = host.hub.guests.connection_index(kept.conn)
                    && host.hub.guests[i].menu_generation == generation
                    && host.hub.guests[i].menu.is_some()
                {
                    host.hub.guests.update(i, |g| {
                        let menu = g.menu.as_mut().unwrap();
                        menu.drag = kept.drag;
                        menu.craft = kept.craft;
                        menu.slot_changed_seen = kept.slot_changed_seen;
                    });
                    kept_clicks.push((kept.conn, kept.owned, kept.machine, kept.places));
                }
            }
            use sunrise_sim::lan::menu::NativeMenuEvent;
            if !native_menu_slots.is_empty() {
                for event in &mut host.hub.native_menu_events {
                    if let NativeMenuEvent::Closed {
                        generation,
                        owned_slots,
                        ..
                    } = event
                        && !owned_slots.is_empty()
                        && let Some(before) = native_menu_slots.remove(generation)
                    {
                        *owned_slots = before;
                    }
                }
            }
            let menus = &frame.menus;
            let mut grids = Vec::new();
            host.hub.guests.update_all(|g| {
                if let Some((_, kept)) = menus
                    .get(&g.player)
                    .filter(|(window, _)| g.placed && *window == window_guard(g))
                {
                    grids.push((g.player, kept.craft_grid.clone()));
                }
                if g.placed
                    && g.menu.is_some()
                    && let Some(before) = native_menu_slots.remove(&g.menu_generation)
                {
                    g.native_menu = before;
                }
            });
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            for (key, grid) in grids {
                *players
                    .parts(key)
                    .expect("a placed guest has a record")
                    .craft2 = grid;
            }
        }
        for (conn, owned, machine, places) in kept_clicks {
            if let Some(owner) = self.guest_menus_mut(lp, conn) {
                owner.owned_menu = owned;
                owner.crafting.machine.restore(machine);
                owner.slot_places = places;
            }
        }
        for (body, kept) in std::mem::take(&mut frame.player_attachments) {
            self.restore_player_attachments(body, kept);
        }
        for ((key, guard), kept) in std::mem::take(&mut frame.player_health) {
            if self.record_body(key) != Some(guard) {
                continue;
            }
            let target = if self
                .acting_record(lp)
                .is_some_and(|(acting, _)| acting == key)
            {
                Some(Target::Player)
            } else {
                (self.server.players.identity(key)).map(|id| Target::Guest(id.conn))
            };
            if let Some(target) = target {
                self.for_player(lp, target, |g, lp| {
                    if let Some(player) = lp.common.pl.player.as_mut() {
                        player.health.data = kept.data;
                        player.events.truncate(kept.events_len);
                        player.health.dead = kept.dead;
                    }
                    if let Some((conn, canceled, time)) = kept.guest
                        && g.server.players.actor_conn() == Some(conn)
                        && g.server
                            .lan
                            .as_ref()
                            .is_some_and(|host| host.hub.guests.connection_index(conn).is_some())
                    {
                        lp.pl.death.death_canceled = canceled;
                        lp.pl.death.death_time = time;
                    }
                });
            }
        }
        crate::game::server_side::decision_engine_server::rollback_in(
            std::mem::take(&mut frame.actions),
            self,
            lp,
        );
        crate::game::server_side::lan_trade_decisions_server::rollback_trade_journal(
            lp,
            std::mem::take(&mut frame.trades),
            self,
        );
        let saved = frame.board.take();
        let restored = saved.is_some();
        self.common.score.abort_frame(saved);
        if restored {
            self.sync_score_registries();
        }
        for (key, kept) in std::mem::take(&mut frame.ender_items) {
            if let Some((_, server)) = self.player_mut(lp, key) {
                server.ender_items = kept;
            }
        }
        for (key, kept) in std::mem::take(&mut frame.player_extra) {
            if let Some((_, server)) = self.player_mut(lp, key) {
                server.data.persistent = kept;
            }
        }
        for ((key, book), (_, kept)) in std::mem::take(&mut frame.player_books) {
            if let Some((_, server)) = self.player_mut(lp, key) {
                server
                    .data
                    .recipe_book
                    .custom
                    .restore(book.as_str().to_owned(), kept);
            }
        }
        for (key, kept) in std::mem::take(&mut frame.players) {
            if let Some((common, _)) = self.player_mut(lp, key) {
                common.inventory = kept.inventory;
                common.armor = kept.armor;
                common.offhand = kept.offhand;
                common.equipment = kept.equipment;
                common.carried = kept.carried;
            }
        }
        if let Some(sequences) = frame.rand_sequences.take() {
            self.server.rand_sequences = sequences;
        }
    }

    /// Resolves which player body `attachment_slot(Holder::Player(uuid), _)` addresses now.
    pub(in crate::game) fn attachment_player_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: u128,
    ) -> Option<(PlayerKey, BodyGuard)> {
        if self.server.players.actor_uuid() == Some(uuid) {
            return self.acting_record(lp);
        }
        let conn = self.attachment_player_connection(lp, uuid)?;
        self.record_of_conn(conn)
    }

    /// Restore a player body's attachment map on its record header while that exact body is current.
    pub(in crate::game) fn restore_player_attachments(
        &mut self,
        (key, guard): (PlayerKey, BodyGuard),
        kept: KeptAttachments,
    ) {
        if self.record_body(key) != Some(guard) {
            return;
        }
        let Some(header) = self.server.players.header_mut(key) else {
            return;
        };
        header.attachments.replace_contents(kept.contents);
        if !kept.indexed {
            header.attachments.unbind_index();
        }
    }

    pub(in crate::game) fn server_tx_run_after(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        after: After,
    ) {
        if let Some(key) = player_effect_of(&after) {
            self.run_as_record(lp, key, after);
            return;
        }
        match after {
            After::BlockEntityRemoved(effects) => {
                self.apply_removed_block_entity_effects(lp, effects)
            }
            After::DispenseEvent(id, (x, y, z), data) => {
                self.server_level_event_at(lp, id, [x, y, z], data)
            }
            After::Payload(payload) => payload.publish(),
            After::Packet(..) | After::ClientMenuClose { .. } => {
                debug_assert!(!self.is_logical_server(), "client-only transaction effect");
            }
            After::Block(_) | After::BulkBlocks(..) | After::ConnectionCell(..) => {}
            After::RecipeBookSettings(owner, player, book, before) => {
                let key = book.as_str();
                let Some((_, server)) = self.player_mut(lp, owner) else {
                    return;
                };
                let flags = server.data.recipe_book.custom.get(key);
                if flags != before.unwrap_or_default() {
                    self.publish_player_book_settings(lp, player, book, flags);
                }
            }
            After::Trade(effect) => self.commit_merchant_effect(lp, *effect),
            After::Composter(effects) => self.commit_composter_effects(lp, effects),
            After::FluidWrite(written) => self.commit_fluid_write(lp, *written),
            After::FluidEffects(effects) => self.commit_fluid_effects(lp, *effects),
            After::DispenserDrop {
                pos,
                facing,
                spawn,
                play_events,
            } => {
                self.commit_dispensed(lp, pos, facing, *spawn, play_events);
            }
            After::DispenserFeedback { pos, facing, event } => {
                self.commit_dispense_feedback(lp, pos, facing, event);
            }
            After::LevelWrite(write) => self.commit_level_write(lp, *write),
            After::EntityTeleport(teleport) => self.run_hook_teleport(lp, *teleport),
            After::PlacementEffect(effect) => self.publish_placement_effect(lp, *effect),
            After::WitherPattern(found, cells) => {
                let _ = self.finish_wither_pattern(lp, found, &cells);
            }
            After::UpdatePlacedBlockEntity(pos, generation) => {
                if lp.common.lv.world.block_entities.generation(&pos) == Some(generation) {
                    self.block_entity_updated(lp, pos);
                }
            }
            After::BlockGameEvent(id, pos, who, state) => {
                self.post_block_game_event(lp, id, pos, who, Some(state));
            }
            After::DestroyBlockGameEvent {
                pos,
                state,
                breaker,
            } => {
                self.post_destroy_block_game_event(lp, pos, state, breaker);
            }
            After::BlockDropSpawns(items, orbs) => self.publish_block_spawns(lp, items, orbs),
            After::Changed(pos) => self.container_changed(lp, pos),
            After::ChangedWithoutHook(pos) => self.container_changed_without_hook(lp, pos),
            After::ChangedHolder { holder, silent } => {
                if !silent && let Some(queue) = &mut self.common.transactions.quick_move_notices {
                    queue.push(QuickMoveNotice {
                        level: LevelKey::of(&lp.common.lv),
                        holder,
                    });
                } else {
                    self.publish_holder_changed(lp, holder, silent);
                }
            }
            After::MenuOpen(conn, identity, open) => {
                let open = open
                    .downcast::<crate::game::server_side::native_menus::PendingMenuOpen>()
                    .unwrap_or_else(|_| panic!("invalid staged menu open payload"));
                self.publish_menu_open(lp, conn, identity, open);
            }
            After::GuestMenu(conn, effects) => self.publish_guest_menu_effects(lp, conn, *effects),
            After::PersonalSidebar(conn, contents) => {
                if contents.is_some() {
                    self.load_scoreboard();
                }
                let board = &self.common.score.board;
                if let Some(host) = &mut self.server.lan {
                    host.hub.update_guest(conn, |guest| {
                        guest.set_personal_sidebar(board, contents.map(|contents| *contents));
                    });
                }
            }
            After::MountEquipment {
                level,
                id,
                at,
                sound,
                equips,
            } => {
                let ran = self.in_level_key(lp, level, |game, lp| {
                    if let Some((sound, center)) = sound {
                        assert!(
                            game.is_logical_server(),
                            "After::MountEquipment is server-only"
                        );
                        game.server_play_sound(&sound, center, 1.0, 1.0);
                    }
                    game.mob_equip_event(lp, id, at, equips);
                });
                if ran.is_err() {
                    log::warn!("Sunrise: a mount's equip effect found its level gone");
                }
            }
            After::MenuClick(reply) => self.publish_menu_click(lp, *reply),
            After::MenuPlacesNotice(conn, uuid, window) => {
                self.queue_menu_places_notice(lp, conn, uuid, window);
            }
            After::FurnaceMenu(effects) => self.publish_furnace_menu_effects(lp, *effects),
            After::StoreCartItems(pos) => self.common.store_cart_items(&mut lp.common, pos),
            After::BackedMenuClick(conn, uuid, menu, window) => {
                self.publish_backed_menu_click(lp, conn, uuid, menu, window);
            }
            After::BreakProgress(breaker, pos, progress) => {
                self.server_destroy_block_progress(lp, breaker, pos, progress);
            }
            After::Biome(key) => {
                self.commit_biome_columns(lp, &std::collections::HashSet::from([key]), &[key]);
            }
            After::Effect(effect) => match effect {
                DeferredEffect::Sound {
                    sound,
                    at,
                    volume,
                    pitch,
                } => {
                    assert!(
                        self.is_logical_server(),
                        "DeferredEffect::Sound is server-only"
                    );
                    self.server_play_sound(sound, at, volume, pitch);
                }
                DeferredEffect::CustomStat { .. }
                | DeferredEffect::ItemStat { .. }
                | DeferredEffect::RestoreStatistics(..)
                | DeferredEffect::ChangeAdvancement { .. } => {
                    unreachable!("a player effect runs as its record")
                }
            },
            After::Drop(pos, stack) => {
                self.spawn_item(lp, stack, pos.map(|p| f64::from(p) + 0.5), [0.0; 3], 10);
            }
            After::PlayerDrop { .. }
            | After::PlayerRespawn { .. }
            | After::GivePickup { .. }
            | After::InventoryTrigger(_)
            | After::TriggerPlayer { .. }
            | After::GiveRest { .. }
            | After::PlayerEquip { .. } => unreachable!("a player effect runs as its record"),
            After::GrindstoneEvent(pos) => self.server_level_event_at(lp, 1042, pos, 0),
            After::StationContent(conn, owner, window) => {
                if self.guest_menus(lp, conn).is_some_and(|menus| {
                    menus.station.id() == owner
                        && menus.station.as_ref().is_some_and(|s| s.window == window)
                }) {
                    self.lan_send_station(lp, conn);
                }
            }
            After::Spawn(at, stack) => self.spawn_item(lp, stack, at, [0.0; 3], 10),
            After::Emptied(id) => {
                let lv = &lp.common.lv;
                let emptied = entity_key_of(&lv.store, id).filter(|&key| {
                    (lv.bodies.items.get(key)).is_some_and(|item| item.stack.count == 0)
                });
                if let Some(key) = emptied {
                    self.remove_dropped(lp, key);
                }
            }
            After::EquipmentSync(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .zip(lp.common.lv.store.base(key))
                        .is_some_and(|(_, base)| !base.is_removed())
                {
                    self.edit_server(lp).request_sync(key, SyncBits::NEEDS);
                }
            }
            After::Equip {
                at,
                sound,
                equips,
                who,
            } => {
                let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(who)), None);
                self.equip_item_effects(lp, at, sound, equips, ctx);
            }
        }
    }

    /// Entity `id` is leaving this level with `map` inside a transaction: its index rows stay until the root closes.
    pub(in crate::game) fn defer_departure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        map: Option<&mut sunrise_mod_runtime::attachments::Attachments>,
    ) {
        let lifetime = resident_lifetime(&mut lp.common.lv, id)
            .map(std::mem::take)
            .unwrap_or_default();
        let registration = map.and_then(|map| map.take_index_binding());
        if let Some(frame) = self.common.transactions.last_mut() {
            frame.departed.push(entities::Departure {
                lifetime,
                registration,
            });
        }
    }

    /// The step `next` of the queue of the commit at `index`, with the entities never to join; a removal step gives one removal at a time.
    fn commit_step(
        &mut self,
        index: usize,
        next: usize,
        run: bool,
    ) -> Option<(entities::Step, Vec<u32>)> {
        let commit = self.common.transactions.committing.get_mut(index)?;
        let step = match commit.queue.get_mut(next)? {
            entities::Step::Tell(announcement) => entities::Step::Tell(*announcement),
            entities::Step::Remove(removals) if run && !removals.is_empty() => {
                entities::Step::Remove(vec![removals[0]])
            }
            entities::Step::Remove(_) => entities::Step::Remove(Vec::new()),
        };
        Some((step, commit.removed.clone()))
    }

    /// Drops the removal at the head of step `next` once it has run, so an unwind still finds it queued.
    fn settle_first_removal(&mut self, index: usize, next: usize) {
        if let Some(commit) = self.common.transactions.committing.get_mut(index)
            && let Some(entities::Step::Remove(removals)) = commit.queue.get_mut(next)
            && !removals.is_empty()
        {
            removals.remove(0);
        }
    }

    /// Publish an item spawned by `preRemoveSideEffects` before returning to the block write.
    pub(in crate::game) fn flush_removal_join(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        watch: u32,
    ) -> bool {
        let key = LevelKey::of(&lp.common.lv);
        let Some(index) = self
            .common
            .transactions
            .committing
            .iter()
            .rposition(|commit| commit.level == key && commit.state != TellState::Sealed)
        else {
            return self.native_joins_flush(lp, false, watch);
        };
        self.tell_commit_joins(lp, index);
        let removed = self.common.transactions.committing[index].removed.clone();
        self.flush_joins(lp, false, watch, &removed, Some(self.server.next_entity))
    }

    /// Tells the commit's joins in order, then adds the kept fresh joins whose add points waited, in that order, so none pairs riding a body a later join refuses.
    fn tell_commit_joins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        index: usize,
    ) -> usize {
        let mut next = 0;
        let mut kept: smallvec::SmallVec<[EntityKey; 4]> = smallvec::SmallVec::new();
        while let Some((step, removed)) = self.commit_step(index, next, false) {
            next += 1;
            if let entities::Step::Tell(announcement) = step
                && announcement.is_join()
            {
                kept.extend(self.tell_announcement(lp, announcement, &removed));
            }
        }
        for key in kept {
            self.lan_add_told(lp, key);
        }
        next
    }

    /// Tells every join first, as the queue grows, then the remaining steps in order, until the queue is empty.
    fn tell_commit(&mut self, lp: &mut crate::game::server_side::ServerTurn, index: usize) {
        let joined = self.tell_commit_joins(lp, index);
        let mut next = 0;
        while let Some((step, removed)) = self.commit_step(index, next, true) {
            match step {
                entities::Step::Tell(announcement) if next < joined && announcement.is_join() => {}
                entities::Step::Tell(announcement) => {
                    if let Some(key) = self.tell_announcement(lp, announcement, &removed) {
                        self.lan_add_told(lp, key);
                    }
                }
                entities::Step::Remove(removals) if removals.is_empty() => {}
                entities::Step::Remove(removals) => {
                    self.remove_committed(lp, index, removals);
                    self.settle_first_removal(index, next);
                    continue;
                }
            }
            next += 1;
        }
        if let Some(commit) = self.common.transactions.committing.get_mut(index) {
            commit.state = TellState::Sealed;
        }
    }

    /// Tells one held announcement; a kept fresh join whose add point waited (`pair`) comes back for its add.
    fn tell_announcement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        announcement: entities::Announcement,
        removed: &[u32],
    ) -> Option<EntityKey> {
        match announcement {
            entities::Announcement::Joins {
                loaded_from_disk,
                through,
            } => {
                self.flush_joins(lp, loaded_from_disk, 0, removed, Some(through));
            }
            entities::Announcement::FreshJoin { key, id, pair } => {
                if !removed.contains(&id) && self.admit_fresh_join(lp, key, id) && pair {
                    return Some(key);
                }
            }
            entities::Announcement::Left(id) => self.entity_left_now(lp, id),
            entities::Announcement::Leaves => {
                self.native_removals_flush(lp);
                self.leaves_now(lp);
            }
        }
        None
    }

    /// Marks `id` as the entity being removed by the commit at `index`; the mark it replaced.
    fn set_removing(&mut self, index: usize, id: Option<u32>) -> Option<u32> {
        let commit = self.common.transactions.committing.get_mut(index)?;
        std::mem::replace(&mut commit.removing, id)
    }

    /// Runs the removals a commit holds, as a removal outside a transaction does.
    fn remove_committed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        index: usize,
        removals: Vec<entities::Removal>,
    ) {
        for removal in removals {
            match removal {
                entities::Removal::Mob { id, killed } => {
                    if killed {
                        self.mob_removal_effects(lp, id);
                    }
                    self.finish_mob_removal(lp, id);
                }
                entities::Removal::Other(entity) | entities::Removal::Kill(entity) => {
                    let outer = self.set_removing(index, Some(entity.id().get()));
                    if let Some(target) = self.native_entity_target(lp, entity) {
                        if matches!(removal, entities::Removal::Kill(_)) {
                            self.kill_target_in_level(lp, target);
                        } else {
                            self.remove_target_now(lp, entity, target);
                        }
                    }
                    self.set_removing(index, outer);
                }
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl crate::game::ServerGame<'_> {
    pub fn test_ender_items<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> &'a [Option<sunrise_items::items::ItemStack>] {
        &lp.pl.ender_items
    }
    pub fn test_lan_guest_swaps(&self) -> Vec<u32> {
        let mut conns: Vec<u32> = self.server.players.stack_conns().collect();
        conns.reverse();
        conns
    }
    pub fn test_clear_hopper(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
    ) {
        lp.lv.hoppers.remove(&pos);
    }
    pub fn test_attachment_slot<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
        access: mod_api::AttachmentAccess,
    ) -> std::result::Result<&'a mut mod_api::Attachments, mod_api::AttachmentError> {
        self.attachment_slot(lp, holder, access)
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;

use sunrise_world::level::LevelAccess as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_resident_game;
    use mod_api::{__private::entity_types as vt, EntityId};
    use sunrise_core::{
        geometry::{Aabb, Vec3},
        nbt::JavaString,
    };
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        classes_generated::EntityC,
        cold::ColdBase,
        occupant::ServerOccupant,
    };

    fn test_base(raw_id: u32) -> EntityBase {
        let id = EntityId::new(raw_id).expect("nonzero entity id");
        EntityBase::new(
            id,
            vt::PIG,
            [0x5458, 0, 0, raw_id as i32],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        )
    }

    fn test_bounds() -> Aabb {
        Aabb::unit_cube(Vec3::new(0.0, 64.0, 0.0))
    }

    #[test]
    #[ignore = "daily"]
    fn host_transaction_abort_rolls_back_spawns_removals_synced_data_and_tags() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let first_id = game.server.next_entity.saturating_add(100);
                let keep_id = EntityId::new(first_id).unwrap();
                let remove_id = EntityId::new(first_id + 1).unwrap();
                let spawn_id = EntityId::new(first_id + 2).unwrap();
                let (keep_key, remove_key) = {
                    let mut edit = game.edit_server(lp);
                    let keep = edit
                        .spawn(
                            test_base(keep_id.get()),
                            ColdBase::new(),
                            test_bounds(),
                            true,
                        )
                        .unwrap();
                    let remove = edit
                        .spawn(
                            test_base(remove_id.get()),
                            ColdBase::new(),
                            test_bounds(),
                            true,
                        )
                        .unwrap();
                    let keep_occ = ServerOccupant::Entity(keep);
                    assert!(edit.tags(keep_occ).unwrap().add(JavaString::from("before")));
                    (keep, remove)
                };
                let keep_occ = ServerOccupant::Entity(keep_key);
                assert!(!lp.common.lv.store.journal().is_open());
                assert!(!lp.common.lv.store.base(keep_key).unwrap().synced().silent());
                assert_eq!(
                    lp.common.lv.store.base(keep_key).unwrap().synced().air,
                    DEFAULT_MAX_AIR
                );

                let spawned_key = game.storage_scope(lp, |game, lp, _| {
                    let spawned = game
                        .edit_server(lp)
                        .spawn(
                            test_base(spawn_id.get()),
                            ColdBase::new(),
                            test_bounds(),
                            true,
                        )
                        .unwrap();
                    assert!(lp.common.lv.store.journal().is_open());
                    assert_eq!(lp.common.lv.store.journal().depth(), 1);
                    assert!(
                        game.edit_server(lp)
                            .remove(remove_key, RemovalReason::Discarded)
                            .is_some()
                    );
                    assert!(lp.common.lv.store.base(remove_key).unwrap().is_removed());
                    {
                        let mut edit = game.edit_server(lp);
                        let mut synced = edit.synced(keep_occ).unwrap();
                        let mut view = synced.view::<EntityC>().unwrap();
                        let _ = view.set(EntityC::DATA_SILENT, true);
                        let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, 42);
                    }
                    {
                        let mut edit = game.edit_server(lp);
                        let mut tags = edit.tags(keep_occ).unwrap();
                        assert!(tags.add(JavaString::from("tentative")));
                        assert!(tags.remove(&JavaString::from("before")));
                    }
                    {
                        let mut tx = game.edit_server_tx(lp);
                        assert_eq!(tx.journal_depth(), 2);
                        {
                            let mut synced = tx.synced(keep_occ).unwrap();
                            let mut view = synced.view::<EntityC>().unwrap();
                            let _ = view.set(EntityC::DATA_NO_GRAVITY, true);
                        }
                        assert!(tx.commit().is_some());
                    }
                    assert_eq!(lp.common.lv.store.journal().depth(), 1);
                    let synced = lp.common.lv.store.base(keep_key).unwrap().synced();
                    assert!(synced.silent());
                    assert_eq!(synced.air, 42);
                    assert!(synced.no_gravity());
                    let tags = lp.common.lv.store.cold(keep_key).unwrap().tags();
                    assert!(tags.contains(&JavaString::from("tentative")));
                    assert!(!tags.contains(&JavaString::from("before")));
                    (spawned, false)
                });

                assert!(!lp.common.lv.store.journal().is_open());
                assert_eq!(lp.common.lv.store.journal().depth(), 0);
                assert!(lp.common.lv.store.base(spawned_key).is_none());
                assert!(lp.common.lv.store.by_id(spawn_id).is_none());
                assert!(game.server.levels.0.directory().route(spawn_id).is_none());
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(remove_key)
                        .is_some_and(|base| !base.is_removed())
                );
                assert_eq!(
                    lp.common.lv.store.by_id(remove_id),
                    Some(ServerOccupant::Entity(remove_key))
                );
                let synced = lp.common.lv.store.base(keep_key).unwrap().synced();
                assert!(!synced.silent());
                assert_eq!(synced.air, DEFAULT_MAX_AIR);
                assert!(!synced.no_gravity());
                let tags = lp.common.lv.store.cold(keep_key).unwrap().tags();
                assert!(tags.contains(&JavaString::from("before")));
                assert!(!tags.contains(&JavaString::from("tentative")));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn nested_host_transaction_commit_and_outer_abort_rolls_back_store_writes() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let first_id = game.server.next_entity.saturating_add(200);
                let keep_id = EntityId::new(first_id).unwrap();
                let child_id = EntityId::new(first_id + 1).unwrap();
                let commit_id = EntityId::new(first_id + 2).unwrap();
                let keep_key = game
                    .edit_server(lp)
                    .spawn(
                        test_base(keep_id.get()),
                        ColdBase::new(),
                        test_bounds(),
                        true,
                    )
                    .unwrap();
                let keep_occ = ServerOccupant::Entity(keep_key);

                // Child-only store scope transfers to outer on nested commit and unwinds on outer abort.
                let child_key = game.storage_scope(lp, |game, lp, _| {
                    assert!(!lp.common.lv.store.journal().is_open());
                    let spawned = game.storage_scope(lp, |game, lp, _| {
                        let spawned = game
                            .edit_server(lp)
                            .spawn(
                                test_base(child_id.get()),
                                ColdBase::new(),
                                test_bounds(),
                                true,
                            )
                            .unwrap();
                        assert!(
                            game.edit_server(lp)
                                .tags(keep_occ)
                                .unwrap()
                                .add(JavaString::from("child_only"))
                        );
                        (spawned, true)
                    });
                    assert_eq!(lp.common.lv.store.journal().depth(), 1);
                    assert!(lp.common.lv.store.base(spawned).is_some());
                    (spawned, false)
                });
                assert!(!lp.common.lv.store.journal().is_open());
                assert!(lp.common.lv.store.base(child_key).is_none());
                assert!(
                    !lp.common
                        .lv
                        .store
                        .cold(keep_key)
                        .unwrap()
                        .tags()
                        .contains(&JavaString::from("child_only"))
                );

                // Nested scopes in both outer and inner merge depth 2 -> 1 on inner commit and unwind on outer abort.
                game.storage_scope(lp, |game, lp, _| {
                    assert!(
                        game.edit_server(lp)
                            .tags(keep_occ)
                            .unwrap()
                            .add(JavaString::from("outer"))
                    );
                    assert_eq!(lp.common.lv.store.journal().depth(), 1);
                    game.storage_scope(lp, |game, lp, _| {
                        assert!(
                            game.edit_server(lp)
                                .tags(keep_occ)
                                .unwrap()
                                .add(JavaString::from("inner"))
                        );
                        assert_eq!(lp.common.lv.store.journal().depth(), 2);
                        ((), true)
                    });
                    assert_eq!(lp.common.lv.store.journal().depth(), 1);
                    ((), false)
                });
                assert_eq!(lp.common.lv.store.journal().depth(), 0);
                let tags = lp.common.lv.store.cold(keep_key).unwrap().tags();
                assert!(!tags.contains(&JavaString::from("outer")));
                assert!(!tags.contains(&JavaString::from("inner")));

                // Root commit settles store scope to depth 0 and persists entity, tag, and synced writes.
                let committed_key = game.storage_scope(lp, |game, lp, _| {
                    let spawned = game
                        .edit_server(lp)
                        .spawn(
                            test_base(commit_id.get()),
                            ColdBase::new(),
                            test_bounds(),
                            true,
                        )
                        .unwrap();
                    assert!(
                        game.edit_server(lp)
                            .tags(keep_occ)
                            .unwrap()
                            .add(JavaString::from("committed"))
                    );
                    {
                        let mut edit = game.edit_server(lp);
                        let mut synced = edit.synced(keep_occ).unwrap();
                        let mut view = synced.view::<EntityC>().unwrap();
                        let _ = view.set(EntityC::DATA_SILENT, true);
                    }
                    (spawned, true)
                });
                assert!(!lp.common.lv.store.journal().is_open());
                assert!(lp.common.lv.store.base(committed_key).is_some());
                assert!(lp.common.lv.store.base(keep_key).unwrap().synced().silent());
                assert!(
                    lp.common
                        .lv
                        .store
                        .cold(keep_key)
                        .unwrap()
                        .tags()
                        .contains(&JavaString::from("committed"))
                );

                let living_raw_id = game.server.next_entity.saturating_add(300);
                let living_id = EntityId::new(living_raw_id).unwrap();
                let living_key = game
                    .edit_server(lp)
                    .spawn(
                        test_base(living_id.get()),
                        ColdBase::new(),
                        test_bounds(),
                        true,
                    )
                    .unwrap();
                game.set_living_credit(lp, living_key, Some(PlayerCredit(11)));
                game.set_living_love(lp, living_key, Some(None));
                assert!(!game.entity_died(lp, living_raw_id));
                assert_eq!(game.living_credit(lp, living_raw_id).map(|c| c.0), Some(11));
                assert_eq!(game.living_love(lp, living_raw_id), Some(None));
                assert!(lp.common.lv.persist.released_deaths.is_empty());

                game.storage_scope(lp, |game, lp, _| {
                    assert!(game.latch_entity_died(lp, living_key));
                    assert!(!game.latch_entity_died(lp, living_key));
                    game.storage_scope(lp, |game, lp, _| {
                        game.set_living_credit(lp, living_key, Some(PlayerCredit(22)));
                        game.set_living_lead_killer(lp, living_key, Some((99, Dim::Overworld)));
                        game.set_living_love(lp, living_key, Some(Some(5)));
                        game.release_living_departure(lp, living_key, living_raw_id);
                        assert!(game.entity_died(lp, living_raw_id));
                        assert_eq!(game.living_credit(lp, living_raw_id).map(|c| c.0), Some(22));
                        assert_eq!(
                            game.living_lead_killer(lp, living_raw_id),
                            Some((99, Dim::Overworld))
                        );
                        assert_eq!(game.living_love(lp, living_raw_id), Some(Some(5)));
                        assert_eq!(lp.common.lv.persist.released_deaths.len(), 1);
                        ((), true)
                    });
                    assert_eq!(
                        game.take_living_lead_killer(lp, living_raw_id),
                        Some((99, Dim::Overworld))
                    );
                    assert_eq!(game.living_lead_killer(lp, living_raw_id), None);
                    ((), false)
                });

                assert!(!game.entity_died(lp, living_raw_id));
                assert_eq!(game.living_credit(lp, living_raw_id).map(|c| c.0), Some(11));
                assert_eq!(game.living_lead_killer(lp, living_raw_id), None);
                assert_eq!(game.living_love(lp, living_raw_id), Some(None));
                assert!(lp.common.lv.persist.released_deaths.is_empty());

                game.storage_scope(lp, |game, lp, _| {
                    assert!(game.latch_entity_died(lp, living_key));
                    game.set_living_lead_killer(lp, living_key, Some((77, Dim::Nether)));
                    game.release_living_departure(lp, living_key, living_raw_id);
                    ((), true)
                });
                assert!(game.entity_died(lp, living_raw_id));
                assert_eq!(
                    game.take_living_lead_killer(lp, living_raw_id),
                    Some((77, Dim::Nether))
                );
                assert_eq!(game.living_lead_killer(lp, living_raw_id), None);
                game.clear_living_died(lp, living_raw_id);
                assert!(!game.entity_died(lp, living_raw_id));
            });
        });
    }
}
