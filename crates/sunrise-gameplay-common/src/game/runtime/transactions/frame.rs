use super::super::maps::MapData;
use super::*;
use indexmap::{IndexMap, IndexSet};
use mod_api::{PlayerRef, RecipeBookTypeKey};
use std::cell::Cell;
use std::sync::{Arc, atomic::AtomicBool};
use sunrise_core::fast_hash::{FxBuild, FxHashMap, FxHashSet};
use sunrise_core::random::LevelRandom;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::{
    mobs::finalize::EffectModifierUndo, recipe_book::BookFlags, store::key::EntityKey,
};

/// What one frame kept of one level's storage, entities and streams, keyed inside by position or id.
pub struct LevelJournal {
    pub key: LevelKey,
    /// Each block entity as it was before this frame first wrote it, in first-write order.
    pub block_entities: IndexMap<Pos, Kept, FxBuild>, // ORDER: first-write replay order (no vanilla field)
    /// Rows moved out of storage when their block was replaced; the first `Some` wins.
    pub removed_block_entities: FxHashMap<Pos, Option<RemovedRow>>, // LOOKUP
    /// Cells whose empty row is deliberate, so the commit creates none: removed by a mod, or staged with no entity.
    pub no_creation: FxHashSet<Pos>, // LOOKUP
    /// A decorated pot lives in its chunk's saved block-entity tags, not the slot table.
    pub saved_pots: FxHashMap<Pos, Option<sunrise_core::nbt::Tag>>, // LOOKUP
    /// Each item slot a slot-only write changed, for a block entity not kept whole.
    pub slots: FxHashMap<(Pos, usize), KeptSlot>, // LOOKUP
    /// Each mod block entity's `energy` tag before energy first moved, for an entity not kept whole.
    pub energy_only: FxHashMap<Pos, KeptEnergy>, // LOOKUP
    /// Each block's original state and the combined update flags of its writes, in first-write order.
    pub blocks: IndexMap<Pos, KeptBlock, FxBuild>, // ORDER: first-write replay order (no vanilla field)
    pub capture_placement: bool,
    /// Each position's original connection cell before this frame first changed it.
    pub connection_groups: FxHashMap<Pos, ConnectionCell>, // LOOKUP
    /// `World.random` before its first draw at this depth.
    pub random: Option<LevelRandom>,
    /// Composter-local random streams before this depth first evaluated their layers.
    pub composter_randoms: ComposterRandoms,
    /// Each quart cell before this frame first wrote it.
    pub biomes: FxHashMap<(i32, i32, i32), u16>, // LOOKUP
    pub mob_health: FxHashMap<u32, KeptMobHealth>, // LOOKUP
    pub mob_effects: FxHashMap<u32, KeptMobEffects>, // LOOKUP
    /// Effect-owned modifier changes in write order, so rows can return to their positions.
    pub effect_modifiers: Vec<(u32, EffectModifierUndo)>,
    /// Each entity's inventory and pending loot before this frame first wrote them.
    pub entities: FxHashMap<u32, KeptEntitySlots>, // LOOKUP
    pub equipment: FxHashMap<u32, KeptEquipment>, // LOOKUP
    pub modifier_changes: FxHashMap<u32, ModifierChanges>, // LOOKUP
    /// Each chested mob's item list length before `entity_slots` first grew it.
    pub mob_lengths: FxHashMap<u32, usize>, // LOOKUP
    pub item_entities: FxHashMap<EntityKey, KeptItemEntity>, // LOOKUP
    pub general_entities: FxHashMap<EntityKey, KeptGeneralEntity>, // LOOKUP
    /// The merge fields of resident experience orbs before the first award touched them.
    pub orbs: FxHashMap<EntityKey, (i32, u32, i32)>, // LOOKUP
    pub boats: IndexMap<EntityKey, crate::game::boats_common::Boat, FxBuild>, // ORDER: first-write rollback order (no vanilla field)
    pub knots: IndexMap<EntityKey, crate::leash_knot::Knot, FxBuild>, // ORDER: first-write rollback order (no vanilla field)
    /// Each entity's, chunk's and the level's attachment map before this frame first reached it.
    pub attachments: FxHashMap<Holder, KeptAttachments>, // LOOKUP
    /// Each chunk's unsaved mark and save queue entry before an attachment map in it was reached.
    pub chunk_marks: FxHashMap<(i32, i32), sunrise_level::world::ChunkMark>, // LOOKUP
    /// Chunks whose committed storage writes must be saved, in first-write order.
    pub save_chunks: IndexSet<(i32, i32), FxBuild>, // ORDER: first-write save order (no vanilla field)
    /// Light rechecks for journaled positions, published at commit and dropped on abort.
    pub light_pending: IndexSet<Pos, FxBuild>, // ORDER: first-write light order (no vanilla field)
    /// Held while strict edits or saved pots may leave tentative values the save gate must refuse.
    pub level_save_gate: Option<SaveGateLease>,
    /// Whether this frame owns an open pinned scope on this level's `EntityStore` journal.
    pub store_scope_open: bool,
    /// Deferred entity lifecycle announcements, removals, and anon persistence restores.
    pub lifetimes: entities::EntityJournal,
}

impl LevelJournal {
    pub fn new(key: LevelKey) -> Self {
        Self {
            key,
            block_entities: Default::default(),
            removed_block_entities: Default::default(),
            no_creation: Default::default(),
            saved_pots: Default::default(),
            slots: Default::default(),
            energy_only: Default::default(),
            blocks: Default::default(),
            capture_placement: false,
            connection_groups: Default::default(),
            random: None,
            composter_randoms: Default::default(),
            biomes: Default::default(),
            mob_health: Default::default(),
            mob_effects: Default::default(),
            effect_modifiers: Vec::new(),
            entities: Default::default(),
            equipment: Default::default(),
            modifier_changes: Default::default(),
            mob_lengths: Default::default(),
            item_entities: Default::default(),
            general_entities: Default::default(),
            orbs: Default::default(),
            boats: Default::default(),
            knots: Default::default(),
            attachments: Default::default(),
            chunk_marks: Default::default(),
            save_chunks: Default::default(),
            light_pending: Default::default(),
            level_save_gate: None,
            store_scope_open: false,
            lifetimes: Default::default(),
        }
    }

    /// Empties every map, keeping their capacities.
    pub fn reset(&mut self) {
        self.block_entities.clear();
        self.removed_block_entities.clear();
        self.no_creation.clear();
        self.saved_pots.clear();
        self.slots.clear();
        self.energy_only.clear();
        self.blocks.clear();
        self.capture_placement = false;
        self.connection_groups.clear();
        self.random = None;
        self.composter_randoms.clear();
        self.biomes.clear();
        self.mob_health.clear();
        self.mob_effects.clear();
        self.effect_modifiers.clear();
        self.entities.clear();
        self.equipment.clear();
        self.modifier_changes.clear();
        self.mob_lengths.clear();
        self.item_entities.clear();
        self.general_entities.clear();
        self.orbs.clear();
        self.boats.clear();
        self.knots.clear();
        self.attachments.clear();
        self.chunk_marks.clear();
        self.save_chunks.clear();
        self.light_pending.clear();
        self.level_save_gate = None;
        self.store_scope_open = false;
        self.lifetimes = Default::default();
    }

    /// True when only `energy_only` may need work at close, so the journal can be recycled directly.
    #[inline]
    pub fn is_lightweight(&self) -> bool {
        self.block_entities.is_empty()
            && self.removed_block_entities.is_empty()
            && self.no_creation.is_empty()
            && self.saved_pots.is_empty()
            && self.slots.is_empty()
            && self.blocks.is_empty()
            && !self.capture_placement
            && self.connection_groups.is_empty()
            && self.random.is_none()
            && self.composter_randoms.is_empty()
            && self.biomes.is_empty()
            && self.mob_health.is_empty()
            && self.mob_effects.is_empty()
            && self.effect_modifiers.is_empty()
            && self.entities.is_empty()
            && self.equipment.is_empty()
            && self.modifier_changes.is_empty()
            && self.mob_lengths.is_empty()
            && self.item_entities.is_empty()
            && self.general_entities.is_empty()
            && self.orbs.is_empty()
            && self.boats.is_empty()
            && self.knots.is_empty()
            && self.attachments.is_empty()
            && self.chunk_marks.is_empty()
            && self.save_chunks.is_empty()
            && self.light_pending.is_empty()
            && self.level_save_gate.is_none()
            && !self.store_scope_open
            && self.lifetimes.is_empty_for_commit()
    }

    pub fn keep_bulk_block(&mut self, pos: Pos, state: u32) {
        self.level_save_gate
            .get_or_insert_with(SaveGateLease::enter);
        self.blocks
            .entry(pos)
            .and_modify(|kept| kept.strict = true)
            .or_insert(KeptBlock {
                state: BlockStateId(state),
                replay: None,
                strict: true,
            });
    }

    pub fn keep_connection_cell(&mut self, pos: Pos, cell: ConnectionCell) {
        self.connection_groups.entry(pos).or_insert(cell);
    }

    /// Keeps the first snapshot of the level's stream.
    pub fn keep_level_random(&mut self, before: impl FnOnce() -> LevelRandom) {
        self.random.get_or_insert_with(before);
    }

    /// Keeps chested mob `id`'s item list length before `entity_slots` grows it, if not yet kept.
    pub fn keep_mob_length(&mut self, id: u32, len: usize) {
        self.mob_lengths.entry(id).or_insert(len);
    }

    /// Keeps a resolved equipment row at its first write; `mob_gear` is absent for a stand.
    pub fn keep_equipment(
        &mut self,
        id: u32,
        equipment: &Equipment,
        mob_gear: Option<&Option<Box<Gear>>>,
    ) {
        self.equipment.entry(id).or_insert_with(|| {
            let slots = Box::new(equipment.clone());
            match mob_gear {
                Some(gear) => KeptEquipment::Mob {
                    slots,
                    gear: gear.clone(),
                },
                None => KeptEquipment::Stand(slots),
            }
        });
    }

    /// A nested commit: first images win, so the parent's older ones stay. Drains `child`.
    pub fn merge_child(&mut self, child: &mut LevelJournal) {
        debug_assert!(self.key == child.key);
        self.level_save_gate = self.level_save_gate.take().or(child.level_save_gate.take());
        // Narrow images go up only where this frame holds no whole capture of the position.
        for (pos, kept) in child.energy_only.drain() {
            // ORDER-FREE: keyed merge, each key independent
            if !self.block_entities.contains_key(&pos) {
                self.energy_only.entry(pos).or_insert(kept);
            }
        }
        for (pos, biome) in child.biomes.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.biomes.entry(pos).or_insert(biome);
        }
        for (pos, cell) in child.connection_groups.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.keep_connection_cell(pos, cell);
        }
        for ((pos, slot), kept) in child.slots.drain() {
            // ORDER-FREE: keyed merge, each key independent
            if !self.block_entities.contains_key(&pos) {
                self.slots.entry((pos, slot)).or_insert(kept);
            }
        }
        for (pos, kept) in child.block_entities.drain(..) {
            self.block_entities.entry(pos).or_insert(kept);
        }
        for (pos, tag) in child.saved_pots.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.saved_pots.entry(pos).or_insert(tag);
        }
        for (pos, removed) in child.removed_block_entities.drain() {
            // ORDER-FREE: keyed merge, first Some per key
            let first = self.removed_block_entities.entry(pos).or_default();
            if first.is_none() {
                *first = removed;
            }
        }
        for pos in child.blocks.keys() {
            self.no_creation.remove(pos);
        }
        self.no_creation.extend(child.no_creation.drain()); // ORDER-FREE: set union, order cannot reach output
        for (pos, block) in child.blocks.drain(..) {
            self.blocks
                .entry(pos)
                .and_modify(|kept| {
                    kept.strict |= block.strict;
                    if let Some(replay) = block.replay {
                        if let Some(earlier) = &mut kept.replay {
                            earlier.flags = merge_block_update_flags(earlier.flags, replay.flags);
                            earlier.level_host = replay.level_host;
                            earlier.replay_removal |= replay.replay_removal;
                            earlier.clear_connection_group |= replay.clear_connection_group;
                        } else {
                            kept.replay = Some(replay);
                        }
                    }
                })
                .or_insert(block);
        }
        self.capture_placement |= std::mem::take(&mut child.capture_placement);
        self.random = self.random.take().or(child.random.take());
        for (chunk, randoms) in child.composter_randoms.drain() {
            let kept = self.composter_randoms.entry(chunk).or_default();
            for (pos, stream) in randoms {
                kept.entry(pos).or_insert(stream);
            }
        }
        for (id, kept) in child.mob_health.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.mob_health.entry(id).or_insert(kept);
        }
        for (id, kept) in child.mob_effects.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.mob_effects.entry(id).or_insert(kept);
        }
        self.effect_modifiers.append(&mut child.effect_modifiers);
        for (id, kept) in child.entities.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.entities.entry(id).or_insert(kept);
        }
        for (id, kept) in child.equipment.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.equipment.entry(id).or_insert(kept);
        }
        for (id, changes) in child.modifier_changes.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.modifier_changes.entry(id).or_default().merge(changes);
        }
        for (id, len) in child.mob_lengths.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.mob_lengths.entry(id).or_insert(len);
        }
        for (key, kept) in child.item_entities.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.item_entities.entry(key).or_default().merge(kept);
        }
        for (key, kept) in child.general_entities.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.general_entities.entry(key).or_default().merge(kept);
        }
        for (key, fields) in child.orbs.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.orbs.entry(key).or_insert(fields);
        }
        for (key, mut boat) in child.boats.drain(..) {
            match self.boats.entry(key) {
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
        for (key, knot) in child.knots.drain(..) {
            self.knots.entry(key).or_insert(knot);
        }
        for (holder, kept) in child.attachments.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.attachments.entry(holder).or_insert(kept);
        }
        for (chunk, mark) in child.chunk_marks.drain() {
            // ORDER-FREE: keyed merge, each key independent
            self.chunk_marks.entry(chunk).or_insert(mark);
        }
        self.save_chunks.extend(child.save_chunks.drain(..));
        self.light_pending.extend(child.light_pending.drain(..));
        self.store_scope_open |= std::mem::take(&mut child.store_scope_open);
        self.lifetimes.merge(std::mem::take(&mut child.lifetimes));
    }
}

/// The journals one frame keeps, one per touched level, in first-touch order.
#[derive(Default)]
pub struct LevelJournals {
    #[allow(clippy::vec_box)]
    list: Vec<Box<LevelJournal>>,
    #[allow(clippy::vec_box)]
    free: Vec<Box<LevelJournal>>,
    last: Cell<u16>,
}

impl LevelJournals {
    const POOL: usize = 8;

    #[inline]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &LevelJournal> + DoubleEndedIterator {
        self.list.iter().map(|journal| &**journal)
    }

    pub fn iter_mut(
        &mut self,
    ) -> impl ExactSizeIterator<Item = &mut LevelJournal> + DoubleEndedIterator {
        self.list.iter_mut().map(|journal| &mut **journal)
    }

    #[inline]
    fn position(&self, key: LevelKey) -> Option<usize> {
        let last = usize::from(self.last.get());
        if self
            .list
            .get(last)
            .is_some_and(|journal| journal.key == key)
        {
            return Some(last);
        }
        let at = self.list.iter().position(|journal| journal.key == key)?;
        self.last.set(at as u16);
        Some(at)
    }

    #[inline]
    pub fn get(&self, key: LevelKey) -> Option<&LevelJournal> {
        let at = self.position(key)?;
        Some(&*self.list[at])
    }

    #[inline]
    pub fn get_mut(&mut self, key: LevelKey) -> Option<&mut LevelJournal> {
        let at = self.position(key)?;
        Some(&mut *self.list[at])
    }

    /// The journal of `key`, made on its first touch; the flag says it was just made.
    pub fn touch(&mut self, key: LevelKey) -> (&mut LevelJournal, bool) {
        if let Some(at) = self.position(key) {
            return (&mut *self.list[at], false);
        }
        assert!(
            self.list.len() < usize::from(u16::MAX),
            "a transaction frame touched too many levels"
        );
        let mut journal = self
            .free
            .pop()
            .unwrap_or_else(|| Box::new(LevelJournal::new(key)));
        journal.key = key;
        self.list.push(journal);
        let at = self.list.len() - 1;
        self.last.set(at as u16);
        (&mut *self.list[at], true)
    }

    #[inline]
    pub fn entry(&mut self, key: LevelKey) -> &mut LevelJournal {
        self.touch(key).0
    }

    /// Takes every journal out, in first-touch order.
    pub fn drain(&mut self) -> std::vec::Drain<'_, Box<LevelJournal>> {
        self.last.set(0);
        self.list.drain(..)
    }

    /// A nested commit: moves each child journal whole where this frame has none, else merges it.
    pub fn merge_child(&mut self, child: &mut LevelJournals) {
        child.last.set(0);
        for mut journal in child.list.drain(..) {
            match self.position(journal.key) {
                Some(at) => {
                    self.list[at].merge_child(&mut journal);
                    if child.free.len() < Self::POOL {
                        journal.reset();
                        child.free.push(journal);
                    }
                }
                None => {
                    assert!(
                        self.list.len() < usize::from(u16::MAX),
                        "a transaction frame touched too many levels"
                    );
                    self.list.push(journal);
                    self.last.set((self.list.len() - 1) as u16);
                }
            }
        }
    }

    /// Resets every journal and keeps up to a few for the next frame to touch levels with.
    pub fn recycle_all(&mut self) {
        self.last.set(0);
        for mut journal in self.list.drain(..) {
            if self.free.len() < Self::POOL {
                journal.reset();
                self.free.push(journal);
            }
        }
    }
}

/// One open transaction: the global journals, plus one `LevelJournal` per level it touched.
#[derive(Default)]
pub struct Frame {
    pub frame: Option<TransactionFrame>,
    pub parent_attachment_query_scope: u64,
    pub levels: LevelJournals,
    /// Named loot streams before tentative block loot, shared by every level.
    pub rand_sequences: Option<sunrise_items::random_sequences::RandomSequences>,
    /// Each player's inventory and saved data before this frame first wrote them.
    pub players: HashMap<PlayerKey, KeptPlayer>,
    /// Ender storage has one journal shared by player and menu writes.
    pub ender_items: HashMap<PlayerKey, Vec<Option<ItemStack>>>,
    /// Saved player extra NBT, shared by player and persistent-data writes, including dead players.
    pub player_extra: HashMap<PlayerKey, Option<sunrise_core::nbt::Tag>>,
    /// A custom book's original flags, in first-write order.
    pub player_books:
        indexmap::IndexMap<(PlayerKey, RecipeBookTypeKey), (PlayerRef, Option<BookFlags>)>, // ORDER: first-write order (no vanilla field)
    /// Synced player health and its unpublished update events before set_health, by record and body.
    pub player_health: HashMap<(PlayerKey, BodyGuard), KeptPlayerHealth>,
    /// Each player body's attachment map before this frame first reached it.
    pub player_attachments: HashMap<(PlayerKey, BodyGuard), KeptAttachments>,
    /// Each detached station before the first click wrote it, by connection and owner.
    pub stations: HashMap<(u32, decision::MenuId), super::super::lan_menu_data::GuestStation>,
    /// Each guest's inventory crafting grid before the first write, with the window it was taken from.
    pub menus: HashMap<PlayerKey, (WindowGuard, KeptMenus)>,
    /// Drag, machine and preview state before a scoped default click.
    pub menu_clicks: HashMap<u64, KeptClick>,
    /// The first drag state written in a guest's mount window.
    pub mount_drags: HashMap<MountClickWindow, QuickCraftDrag>,
    /// Mount window identities to reconcile once the outermost transaction has settled.
    pub mount_replies: indexmap::IndexSet<MountClickWindow>, // ORDER: reply order (no vanilla field)
    pub menu_click_active: Option<u32>,
    /// Each native window's slots before the first write, by menu generation.
    pub native_menu_slots: HashMap<u64, Vec<Option<ItemStack>>>,
    pub menu_data: MenuDataJournal,
    /// The scoreboard before this frame first wrote it, whole.
    pub board: Option<sunrise_game_data::scoreboard::Scoreboard>,
    /// Held once this frame reaches an attachment map, until it closes.
    pub save_gate: Option<SaveGateLease>,
    /// New map data and its reserved IDs; neither enters the saved map table until root commit.
    pub new_maps: BTreeMap<i32, MapData>, // LOOKUP
    /// What the root commit does, in order, each effect tagged with where it runs.
    pub after: Vec<Tagged>,
    /// Internal decide/fire/apply state for menu actions.
    pub actions: decision::Journal,
    /// Merchant takes keep their session, mob, statistics and criterion progress together.
    pub trades: super::super::lan_menu_data::Journal,
    pub packets: Option<sunrise_sim::lan::conn::transaction_packets::Scope>,
    pub captured_packets: Vec<sunrise_sim::lan::conn::transaction_packets::Packets>,
    pub action: Option<decision::ActiveAction>,
    /// A scratch slot owned by this frame, and before-images of ancestor loans it wrote.
    pub owned_scratch: Option<u64>,
    pub scratch_kept: HashMap<u64, scratch::Scratch>,
    /// Each attachment map that went with an entity to another level, by the id it arrived under.
    pub travelled: HashMap<u32, KeptAttachments>,
    /// The level and id each entity that left its level arrived under, by source id.
    pub travelled_ids: HashMap<u32, (LevelKey, u32)>,
    /// The index rows of the entities that left their level, kept until the root closes.
    pub departed: Vec<entities::Departure>,
    /// The entities taken for a transfer whose arrival is not adopted yet, by source id.
    pub in_flight: HashMap<u32, entities::ArrivalRollback>,
    /// Push-listener flags of capability caches refreshed while this frame was innermost.
    pub armed_caches: Vec<Arc<AtomicBool>>,
    /// Mod-owned snapshot journal participants enlisted at this depth.
    pub snapshot_journals: mod_api::__private::SnapshotJournalFrame,
}

impl Frame {
    /// Queues `after` where its own home says, given the level `writer` that it was written in.
    pub fn queue(&mut self, writer: LevelKey, after: After) {
        let at = after.at(writer);
        self.push_after(at, after);
    }

    /// Queues an effect that needs no level to run in.
    pub fn push_global(&mut self, after: After) {
        debug_assert!(after.is_global());
        self.push_after(AfterAt::Global, after);
    }

    /// Queues `after` at `at`, and makes a journal for every level it names, in its tag or payload.
    pub fn push_after(&mut self, at: AfterAt, after: After) {
        if let AfterAt::Level(key) = at {
            self.levels.entry(key);
        }
        if let Some(key) = after.home() {
            self.levels.entry(key);
        }
        self.after.push(Tagged { at, after });
    }

    pub fn keep_player(
        &mut self,
        owner: PlayerKey,
        ender_items: &[Option<ItemStack>],
        player_extra: Option<&sunrise_core::nbt::Tag>,
        capture: impl FnOnce() -> KeptPlayer,
    ) {
        self.ender_items
            .entry(owner)
            .or_insert_with(|| ender_items.to_vec());
        self.player_extra
            .entry(owner)
            .or_insert_with(|| player_extra.cloned());
        self.players.entry(owner).or_insert_with(capture);
    }

    /// True when every global journal is empty and every level journal is lightweight.
    #[inline]
    pub fn is_lightweight(&self) -> bool {
        self.snapshot_journals.is_empty()
            && self.rand_sequences.is_none()
            && self.players.is_empty()
            && self.ender_items.is_empty()
            && self.player_extra.is_empty()
            && self.player_books.is_empty()
            && self.player_health.is_empty()
            && self.player_attachments.is_empty()
            && self.stations.is_empty()
            && self.menus.is_empty()
            && self.menu_clicks.is_empty()
            && self.mount_drags.is_empty()
            && self.mount_replies.is_empty()
            && self.menu_click_active.is_none()
            && self.native_menu_slots.is_empty()
            && self.menu_data.is_empty()
            && self.board.is_none()
            && self.save_gate.is_none()
            && self.new_maps.is_empty()
            && self.after.is_empty()
            && self.actions.is_empty()
            && self.trades.is_empty()
            && self.packets.is_none()
            && self.captured_packets.is_empty()
            && self.action.is_none()
            && self.owned_scratch.is_none()
            && self.scratch_kept.is_empty()
            && self.travelled.is_empty()
            && self.travelled_ids.is_empty()
            && self.departed.is_empty()
            && self.in_flight.is_empty()
            && self.levels.iter().all(LevelJournal::is_lightweight)
    }
}

/// Where a queued effect runs when the root commit publishes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterAt {
    Global,
    Level(LevelKey),
}

pub struct Tagged {
    pub at: AfterAt,
    pub after: After,
}

pub enum After {
    BlockEntityRemoved(RemovedBlockEntityEffects),
    /// Reserved raw bytes publish only when their connection incarnation is still live.
    Payload(super::super::payload_transport::Deferred),
    /// A validated packet carries its protocol incarnation and submitting mod for publication errors.
    Packet(
        sunrise_sim::raw_payloads::queued_writer::PreparedPacket,
        Option<&'static str>,
    ),
    /// Close only the client menu this request addressed, even if its window id was reused.
    ClientMenuClose {
        menu: mod_api::MenuRef,
        prepared: Option<sunrise_sim::raw_payloads::queued_writer::PreparedPacket>,
    },
    Composter(super::super::composter_data::Effects),
    DispenseEvent(i32, Pos, i32),
    /// A mod's world pickup or placement of fluid, its block already set.
    FluidWrite(Box<super::super::world_fluid_data::WrittenFluid>),
    /// A bucket's sound and fluid game event (`level_play_fluid_effects`).
    FluidEffects(Box<super::super::world_fluid_data::FluidEffects>),
    /// A dispenser drop in the source level, with optional overflow click and smoke.
    DispenserDrop {
        pos: Pos,
        facing: sunrise_core::geometry::Direction,
        spawn: Box<super::super::spill_common::Spawn>,
        play_events: bool,
    },
    /// Sound and smoke for a mod's accepted dispense reply, after its behaviour's effects.
    DispenserFeedback {
        pos: Pos,
        facing: sunrise_core::geometry::Direction,
        event: i32,
    },
    /// `BlockEntity.setChanged`.
    Changed(Pos),
    /// `BlockEntity.setChanged` dirty/comparator updates without reentering `contents_changed`.
    ChangedWithoutHook(Pos),
    /// A notice for a specific resident row, not a replacement at the same position.
    ChangedHolder {
        holder: BlockEntityIdentity,
        silent: bool,
    },
    GuestMenu(u32, Box<super::super::lan_menu_data::GuestMenuEffects>),
    /// Publish both the connection-local state and its packets together, never on abort.
    PersonalSidebar(
        u32,
        Option<Box<sunrise_sim::lan::scoreboard::SidebarContents>>,
    ),
    /// Equipment transitions from a mount menu, with distinct sound and game event positions.
    MountEquipment {
        level: LevelKey,
        id: u32,
        at: [f64; 3],
        sound: Option<(String, [f64; 3])>,
        equips: bool,
    },
    MenuClick(Box<super::super::lan_menu_data::MenuClickReply>),
    /// The server owns and decodes the staged open payload.
    MenuOpen(u32, i32, Box<dyn std::any::Any + Send>),
    MenuPlacesNotice(u32, u128, i32),
    FurnaceMenu(Box<super::super::lan_menu_data::FurnaceMenuEffects>),
    StoreCartItems(Pos),
    BackedMenuClick(u32, u128, mod_api::MenuRef, i32),
    /// `ServerLevel.destroyBlockProgress`: breaker id, position, stage.
    BreakProgress(i32, [i32; 3], i32),
    /// Publish a block write, coalesced per cell.
    Block(BlockStep),
    /// A strict bulk edit's notices; its storage bookkeeping is recorded before the callbacks run.
    BulkBlocks(
        sunrise_level::block_edit::BulkPublication,
        Vec<super::super::block_edits_common::Tracked>,
        Vec<sunrise_level::world::WatchedWrite>,
        Vec<[i32; 3]>,
        StrictBlockSteps,
    ),
    /// An explicit connection group or appearance write, published in order with block writes.
    ConnectionCell(Pos, CellEdit),
    /// A validated level write host effect; never published on abort.
    LevelWrite(Box<super::super::journal_level_effects::PendingWrite>),
    /// A block hook's teleport; never run on abort.
    EntityTeleport(Box<super::super::spill_common::EntityTeleport>),
    PlacementEffect(Box<sunrise_world::level::ticks::PlacementEffect>),
    WitherPattern(sunrise_sim::block_pattern::PatternMatch, Vec<[i32; 3]>),
    UpdatePlacedBlockEntity(Pos, u64),
    BlockGameEvent(
        &'static str,
        [i32; 3],
        Option<sunrise_sim::mobs::Who>,
        BlockStateId,
    ),
    DestroyBlockGameEvent {
        pos: [i32; 3],
        state: BlockStateId,
        breaker: Option<mod_api::EntityRef>,
    },
    BlockDropSpawns(
        Vec<super::super::spill_common::Spawn>,
        Vec<([f64; 3], u32, i32)>,
    ),
    /// Save, remesh and resend a changed biome column.
    Biome((i32, i32)),
    /// Deferred interaction effects, replayed in the same root-commit order.
    Effect(DeferredEffect),
    /// Effects of a tentative merchant take, published only at the root.
    Trade(Box<super::super::lan_menu_data::Effect>),
    /// `Block.popResource`.
    Drop([i32; 3], ItemStack),
    /// `Player.drop(stack, false)` by `player`: what no longer fits, thrown from `eye` in `level` even if the record is gone.
    PlayerDrop {
        player: PlayerKey,
        body: BodyGuard,
        level: LevelKey,
        eye: [f64; 3],
        stack: ItemStack,
    },
    /// A respawn replaces the body behind `player`; `body` is the one it replaced.
    PlayerRespawn {
        player: PlayerKey,
        body: BodyGuard,
    },
    /// `/give`'s fake item and pickup sound in the receiving player's level.
    GivePickup {
        player: PlayerKey,
        body: BodyGuard,
        level: LevelKey,
        prototype: ItemStack,
    },
    InventoryTrigger(PlayerKey),
    /// A player-only criterion deferred while its exact record is suspended beneath another actor.
    TriggerPlayer {
        player: PlayerKey,
        body: BodyGuard,
        trigger: &'static str,
    },
    GrindstoneEvent([i32; 3]),
    StationContent(u32, decision::MenuId, i32),
    /// What did not fit of a `/give`, thrown in `level` as it was accepted, or at `eye` if the player is gone.
    GiveRest {
        player: PlayerKey,
        body: BodyGuard,
        rest: ItemStack,
        owner: Option<[i32; 4]>,
        level: LevelKey,
        eye: [f64; 3],
    },
    PlayerEquip {
        player: PlayerKey,
        body: BodyGuard,
        slot: String,
        stack: Option<ItemStack>,
    },
    RecipeBookSettings(PlayerKey, PlayerRef, RecipeBookTypeKey, Option<BookFlags>),
    /// An item split off an item entity, dropped where it is.
    Spawn([f64; 3], ItemStack),
    /// The item entity with this id was emptied: removed, unless it holds items again.
    Emptied(u32),
    /// A component-only mob equipment write must reach the normal tracker even if the mob is idle.
    EquipmentSync(u32),
    /// `LivingEntity.onEquipItem`'s sound and equip/unequip game event at the entity `who` is.
    Equip {
        at: [f64; 3],
        sound: Option<String>,
        equips: bool,
        who: u32,
    },
}

/// How an effect picks the level it runs in.
enum Scope {
    Global,
    Writer,
    Payload,
}

impl After {
    /// The level this effect names in its own payload, which a frame must also keep a journal for.
    pub fn home(&self) -> Option<LevelKey> {
        match self {
            Self::MountEquipment { level, .. }
            | Self::PlayerDrop { level, .. }
            | Self::GivePickup { level, .. }
            | Self::GiveRest { level, .. } => Some(*level),
            _ => None,
        }
    }

    /// Where this effect runs; `writer` is the level the write touched, or the one it addressed.
    pub fn at(&self, writer: LevelKey) -> AfterAt {
        match self.scope() {
            Scope::Global => AfterAt::Global,
            Scope::Writer => AfterAt::Level(writer),
            Scope::Payload => {
                AfterAt::Level(self.home().expect("payload-scoped effect names its level"))
            }
        }
    }

    /// Whether the effect needs no level to run in.
    pub fn is_global(&self) -> bool {
        matches!(self.scope(), Scope::Global)
    }

    /// Exhaustive, so a new variant cannot compile without a home.
    fn scope(&self) -> Scope {
        match self {
            Self::BlockEntityRemoved(_)
            | Self::Composter(_)
            | Self::DispenseEvent(..)
            | Self::FluidWrite(_)
            | Self::FluidEffects(_)
            | Self::DispenserDrop { .. }
            | Self::DispenserFeedback { .. }
            | Self::Changed(_)
            | Self::ChangedWithoutHook(_)
            | Self::ChangedHolder { .. }
            | Self::StoreCartItems(_)
            | Self::BreakProgress(..)
            | Self::Block(_)
            | Self::BulkBlocks(..)
            | Self::ConnectionCell(..)
            | Self::LevelWrite(_)
            | Self::EntityTeleport(_)
            | Self::PlacementEffect(_)
            | Self::WitherPattern(..)
            | Self::UpdatePlacedBlockEntity(..)
            | Self::BlockGameEvent(..)
            | Self::DestroyBlockGameEvent { .. }
            | Self::BlockDropSpawns(..)
            | Self::Biome(_)
            | Self::Drop(..)
            | Self::GrindstoneEvent(_)
            | Self::Spawn(..)
            | Self::Emptied(_)
            | Self::EquipmentSync(_)
            | Self::Equip { .. } => Scope::Writer,
            Self::MountEquipment { .. } => Scope::Payload,
            Self::Effect(effect) => match effect {
                DeferredEffect::Sound { .. } => Scope::Writer,
                DeferredEffect::CustomStat { .. }
                | DeferredEffect::ItemStat { .. }
                | DeferredEffect::RestoreStatistics(..)
                | DeferredEffect::ChangeAdvancement { .. } => Scope::Global,
            },
            Self::Payload(_)
            | Self::Packet(..)
            | Self::ClientMenuClose { .. }
            | Self::GuestMenu(..)
            | Self::PersonalSidebar(..)
            | Self::MenuClick(_)
            | Self::MenuOpen(..)
            | Self::MenuPlacesNotice(..)
            | Self::FurnaceMenu(_)
            | Self::BackedMenuClick(..)
            | Self::StationContent(..)
            | Self::Trade(_)
            | Self::PlayerDrop { .. }
            | Self::PlayerRespawn { .. }
            | Self::GivePickup { .. }
            | Self::InventoryTrigger(_)
            | Self::TriggerPlayer { .. }
            | Self::GiveRest { .. }
            | Self::PlayerEquip { .. }
            | Self::RecipeBookSettings(..) => Scope::Global,
        }
    }
}

/// Effects shared by transactional interaction contexts.
pub enum DeferredEffect {
    CustomStat {
        player: PlayerKey,
        key: &'static str,
        amount: i32,
    },
    /// `Player.awardStat` of an item statistic (`used`, `crafted`...) for `item`.
    ItemStat {
        player: PlayerKey,
        stat: &'static str,
        item: Arc<str>,
        amount: i32,
    },
    Sound {
        sound: &'static str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    },
    /// `PlayerRef::set_statistics` inside a transaction: counters and criterion scores replaced together.
    RestoreStatistics(PlayerKey, Box<sunrise_gameplay_common::stats::StatValues>),
    ChangeAdvancement {
        player: PlayerKey,
        id: String,
        criterion: Option<String>,
        grant: bool,
    },
}
