//! `host.transaction`: each frame journals every level it writes and commits in place, and an irrevocable operation is refused while a frame overlaps it.
use super::{BlockEntity, BlockStateId, Dim, lan_menu_data::MountClickWindow};
use crate::game::{GameGameExt1 as _, resident_state::ResidentStateGameExt1 as _};
use mod_api::{
    __private::TransactionFrame, TransactionContext, TransactionLifecycle, TransactionScopeError,
};
use std::collections::{BTreeMap, HashMap};
use sunrise_core::{fast_hash::FxHashMap, geometry::Vec3, position::BlockPos, random::LevelRandom};
use sunrise_gameplay_common::hoppers::HopperState;
use sunrise_items::equipment::Equipment;
use sunrise_items::items::ItemStack;
use sunrise_level::{
    block_entities::BlockEntityIdentity,
    chunk::{CellEdit, ConnectionCell},
    effects::EffectInstance,
    world::{BlockEntityExtras, ModifiedChunks, World},
};
use sunrise_mod_runtime::attachments::{AttachmentQueryScopes, Attachments, Holder};
use sunrise_sim::{
    living_attributes::ModifierChanges,
    menu::QuickCraftDrag,
    mobs::{StoredEffect, gear::Gear},
    store::{entity_store::SyncBits, key::EntityKey},
};
use sunrise_world::level::flags;

#[path = "transactions/decision.rs"]
pub mod decision;
#[path = "transactions/entities.rs"]
pub mod entities;
#[path = "transactions/frame.rs"]
pub mod frame;
#[path = "transactions/lease.rs"]
pub mod lease;
#[path = "transactions/level_key.rs"]
pub mod level_key;
#[allow(unused_imports)]
pub use entities::{Announcement, ArrivalRollback};
pub use frame::{After, AfterAt, DeferredEffect, Frame, LevelJournal, LevelJournals, Tagged};
pub use level_key::LevelKey;
pub use sunrise_sim::lan::PlayerKey;
#[path = "transactions/scratch.rs"]
pub mod scratch;

/// A notice names the container that received the write, not a replacement at its position.
pub struct QuickMoveNotice {
    pub level: LevelKey,
    pub holder: BlockEntityIdentity,
}

/// Why a quick-move notice was not published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickMoveSkip {
    LevelRetired,
    HolderReplaced,
    Unwound,
}

/// What became of one quick-move notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickMoveNoticeOutcome {
    Published,
    Skipped(QuickMoveSkip),
}

/// Every notice's outcome, counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuickMoveCounts {
    pub published: u64,
    pub level_retired: u64,
    pub holder_replaced: u64,
    pub unwound: u64,
}

impl QuickMoveCounts {
    pub fn record(&mut self, outcome: QuickMoveNoticeOutcome, n: u64) {
        let slot = match outcome {
            QuickMoveNoticeOutcome::Published => &mut self.published,
            QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::LevelRetired) => &mut self.level_retired,
            QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::HolderReplaced) => {
                &mut self.holder_replaced
            }
            QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::Unwound) => &mut self.unwound,
        };
        *slot += n;
    }
}

pub(in crate::game) struct QuickMoveFinalizer<'a, 'g, S: crate::game::SideGame<'g>> {
    pub(in crate::game) game: &'a mut S,
    pub(in crate::game) outer: Option<Vec<QuickMoveNotice>>,
    resource: std::marker::PhantomData<fn(&'g ()) -> &'g ()>,
}

impl<'a, 'g, S: crate::game::SideGame<'g>> QuickMoveFinalizer<'a, 'g, S> {
    #[inline(always)]
    pub(in crate::game) fn new(game: &'a mut S, outer: Option<Vec<QuickMoveNotice>>) -> Self {
        Self {
            game,
            outer,
            resource: std::marker::PhantomData,
        }
    }
}

impl<'g, S: crate::game::SideGame<'g>> Drop for QuickMoveFinalizer<'_, 'g, S> {
    fn drop(&mut self) {
        let transactions = &mut self.game.transactions;
        if let Some(unpublished) = transactions.quick_move_notices.take() {
            let skipped = QuickMoveNoticeOutcome::Skipped(QuickMoveSkip::Unwound);
            transactions
                .quick_move_outcomes
                .record(skipped, unpublished.len() as u64);
        }
        transactions.quick_move_notices = self.outer.take();
    }
}

pub type Pos = (i32, i32, i32);

/// The last pending value at this depth for a connection, menu generation and data index.
pub type MenuDataJournal = BTreeMap<(u32, u64, usize), i32>;
/// Each composter port's transactional random stream, by chunk and position.
pub type ComposterRandoms = FxHashMap<(i32, i32), FxHashMap<Pos, LevelRandom>>;

static SAVE_GATES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether no save gate is held, so a save sees no tentative storage.
pub fn save_gate_settled() -> bool {
    SAVE_GATES.load(std::sync::atomic::Ordering::Acquire) == 0
}

/// Holds saves back while storage it guards may be tentative; dropping it lets them run.
#[derive(Debug)]
pub struct SaveGateLease(());

impl SaveGateLease {
    pub fn enter() -> Self {
        SAVE_GATES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self(())
    }
}

impl Drop for SaveGateLease {
    fn drop(&mut self) {
        SAVE_GATES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// What the irrevocable gate reads of the open transactions, for one footprint.
pub struct TransactionSettlementProbe<'a> {
    tx: &'a OpenTransactions,
    affects: crate::game::irrevocable_gate::Affects,
    require_empty_stack: bool,
    pin_check: &'a dyn Fn(crate::game::irrevocable_gate::LevelInstance) -> bool,
}

impl crate::game::irrevocable_gate::SettlementProbe for TransactionSettlementProbe<'_> {
    fn open_frame_overlaps(&self, affects: &crate::game::irrevocable_gate::Affects) -> bool {
        use crate::game::irrevocable_gate::SharedResources;
        if self.require_empty_stack {
            return !self.tx.is_empty();
        }
        let shared = affects.shared;
        self.tx.open_frames().any(|frame| {
            frame
                .levels
                .iter()
                .any(|journal| (affects.levels.iter()).any(|level| journal.key.instance == level.0))
                || (!affects.players.is_empty()
                    && (!frame.players.is_empty()
                        || !frame.player_health.is_empty()
                        || !frame.player_attachments.is_empty()
                        || !frame.ender_items.is_empty()
                        || !frame.player_extra.is_empty()
                        || !frame.player_books.is_empty()))
                || (!affects.windows.is_empty()
                    && (!frame.menus.is_empty()
                        || !frame.menu_clicks.is_empty()
                        || !frame.stations.is_empty()
                        || !frame.mount_drags.is_empty()
                        || !frame.native_menu_slots.is_empty()
                        || !frame.menu_data.is_empty()
                        || !frame.actions.is_empty()
                        || !frame.trades.is_empty()))
                || (shared.intersects(SharedResources::RAND_SEQUENCES)
                    && frame.rand_sequences.is_some())
                || (shared.intersects(SharedResources::BOARD) && frame.board.is_some())
                || (shared.intersects(SharedResources::SNAPSHOT_JOURNALS)
                    && !frame.snapshot_journals.is_empty())
                || (shared.intersects(SharedResources::NEW_MAPS) && !frame.new_maps.is_empty())
        })
    }

    fn unsealed_commit_overlaps(&self, affects: &crate::game::irrevocable_gate::Affects) -> bool {
        if self.require_empty_stack {
            return self.tx.is_committing();
        }
        matches!(self.tx.closing, Some(TransactionLifecycle::RootClosing))
            || self.tx.committing.iter().any(|commit| {
                commit.state != entities::TellState::Sealed
                    && (affects.levels.iter()).any(|level| commit.level.instance == level.0)
            })
    }

    fn pin_blocks_settlement(&self, level: crate::game::irrevocable_gate::LevelInstance) -> bool {
        (self.pin_check)(level)
    }
}

pub struct LivingUndoFrame {
    pub frame: TransactionFrame,
    // ORDER: first-write rollback order (no vanilla field)
    pub living: indexmap::IndexMap<
        (LevelKey, EntityKey),
        Option<crate::game::resident_state::LivingCold>,
        sunrise_core::fast_hash::FxBuild,
    >,
    pub released_deaths: Vec<(LevelKey, Vec<crate::game::resident_memory::ReleasedDeath>)>,
}

impl LivingUndoFrame {
    pub fn new(frame: TransactionFrame) -> Self {
        Self {
            frame,
            living: Default::default(),
            released_deaths: Vec::new(),
        }
    }

    pub fn merge_child(&mut self, child: Self) {
        for (key, was) in child.living {
            self.living.entry(key).or_insert(was);
        }
        for (level, snapshot) in child.released_deaths {
            if !self.released_deaths.iter().any(|(at, _)| *at == level) {
                self.released_deaths.push((level, snapshot));
            }
        }
    }
}

/// The open transactions, innermost last, and which close is running, if any: what
/// `transaction_lifecycle` reads.
#[derive(Default)]
pub struct OpenTransactions {
    pub frames: Vec<Box<Frame>>,
    pub living_undo: Vec<LivingUndoFrame>,
    /// The stacks `suspend` moved aside, outermost first; their journals still count as open.
    #[allow(clippy::vec_box)]
    pub suspended: Vec<Vec<Box<Frame>>>,
    /// Recycled lightweight frames, so hot transactions skip re-initializing their maps.
    #[allow(clippy::vec_box)]
    free_frames: Vec<Box<Frame>>,
    /// Advanced by every abort that restored anything; fallback capability caches armed inside a frame compare it.
    pub abort_epoch: u64,
    pub attachment_query_scopes: AttachmentQueryScopes,
    // A live, non-ZST address distinguishes journal instances.
    pub(in crate::game) tag: Option<Box<u8>>,
    pub(in crate::game) next_frame: u64,
    /// Live scratch rows; the frame opening a loan owns its ID.
    pub scratch: FxHashMap<u64, scratch::Scratch>, // LOOKUP
    pub closing: Option<TransactionLifecycle>,
    /// Implicit container notices waiting for this quick move's source settlement.
    pub quick_move_notices: Option<Vec<QuickMoveNotice>>,
    /// Every quick-move notice's outcome since the tree started.
    pub quick_move_outcomes: QuickMoveCounts,
    /// How many writes the journals have been asked to keep, ever: a whole-state epoch that no
    /// restore moves back. A decision that read a player's inventory or a container's slots
    /// compares it before and after its listeners ran; an equal rewrite counts as a write.
    pub writes: u64,
    /// The same count for a player's own state only (inventory, cursor, menu storage): what a
    /// decision that must stay open to other writes (a mod's move into another block) reads.
    pub player_writes: u64,
    /// The root commits telling their joins and leaves, outermost first: a listener's command in
    /// another level can commit a transaction there while this level's commit is told.
    pub committing: Vec<entities::Committing>,
    /// Every level whose retirement the open tree holds back, whether or not a frame wrote it.
    pub held: Vec<LevelKey>,
    /// Active retained original-player attachment maps during `player_clone` dispatch,
    /// kept in sync with open transaction frames so mutations roll back on abort.
    pub(in crate::game) retained_original_attachments:
        Vec<std::sync::Arc<std::sync::Mutex<super::player_state::OriginalAttachmentSlot>>>,
    /// Root-commit queue for mod-owned [`mod_api::SnapshotJournal`] participants.
    pub snapshot_journals: mod_api::__private::SnapshotJournalCoordinator,
    #[cfg(any(test, feature = "test-support"))]
    pub trace: Option<std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
}

impl OpenTransactions {
    pub(in crate::game) fn next_frame(&mut self) -> TransactionFrame {
        let tag = self.tag.get_or_insert_with(|| Box::new(0));
        let journal = std::ptr::from_ref(&**tag) as usize;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .expect("transaction frame sequence exhausted");
        TransactionFrame::new(journal, self.next_frame, self.frames.len())
    }

    /// Pushes a frame with identity `token`, from the pool when one is free.
    pub(in crate::game) fn open_frame(
        &mut self,
        token: TransactionFrame,
        parent_attachment_query_scope: u64,
    ) {
        let mut frame = self.free_frames.pop().unwrap_or_default();
        frame.frame = Some(token);
        frame.parent_attachment_query_scope = parent_attachment_query_scope;
        frame.packets = sunrise_sim::lan::conn::transaction_packets::Scope::nested();
        self.frames.push(frame);
    }

    /// Holds back the retirement of `entities`, the storage of `key`, until the root closes; once per level.
    pub fn hold_retirement(
        &mut self,
        key: LevelKey,
        entities: &mut sunrise_level::block_entities::BlockEntities,
    ) {
        if !entities.defers_retirement() {
            entities.defer_retirement();
            self.held.push(key);
        }
    }

    /// Lets go of the hold on `key` once its storage retires, so the next root holds it afresh.
    pub fn release_hold(&mut self, key: LevelKey) {
        self.held.retain(|held| *held != key);
    }

    pub fn push_retained_original(
        &mut self,
        slot: std::sync::Arc<std::sync::Mutex<super::player_state::OriginalAttachmentSlot>>,
    ) {
        self.retained_original_attachments.push(slot);
    }

    pub fn pop_retained_original(&mut self) {
        self.retained_original_attachments.pop();
    }

    pub fn close_retained_originals(&self, frame: Option<TransactionFrame>, commit: bool) {
        if let Some(frame) = frame {
            for slot in &self.retained_original_attachments {
                slot.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .close_frame(frame, commit);
            }
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    #[inline]
    pub fn last(&self) -> Option<&Frame> {
        self.frames.last().map(Box::as_ref)
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut Frame> {
        self.frames.last_mut().map(Box::as_mut)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Frame> + DoubleEndedIterator {
        self.frames.iter().map(Box::as_ref)
    }

    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = &mut Frame> + DoubleEndedIterator {
        self.frames.iter_mut().map(Box::as_mut)
    }

    /// The innermost frame's journal of `key`, made on its first touch; none with no frame open.
    #[inline]
    pub fn level_mut(&mut self, key: LevelKey) -> Option<&mut LevelJournal> {
        Some(self.frames.last_mut()?.levels.entry(key))
    }

    /// Every frame holding undo images: the active stack, then each suspended one.
    pub fn open_frames(&self) -> impl Iterator<Item = &Frame> {
        self.frames
            .iter()
            .chain(self.suspended.iter().flatten())
            .map(Box::as_ref)
    }

    /// Whether any frame is open, active or suspended: each still holds undo images.
    pub fn has_open_frames(&self) -> bool {
        self.open_frames().next().is_some()
    }

    /// Whether no frame, running commit or close references the storage lifetime `instance`.
    pub fn releases(&self, instance: u64) -> bool {
        !matches!(self.closing, Some(TransactionLifecycle::RootClosing))
            && self
                .committing
                .iter()
                .all(|commit| commit.level.instance != instance)
            && self.open_frames().all(|frame| {
                frame
                    .levels
                    .iter()
                    .all(|journal| journal.key.instance != instance)
            })
    }

    /// Moves every open frame aside, so writes publish at once on a fresh stack until `resume`.
    pub fn suspend(&mut self) -> SuspendGuard {
        self.suspended.push(std::mem::take(&mut self.frames));
        SuspendGuard {
            depth: self.suspended.len(),
        }
    }

    /// Puts the frames of `guard` back; the stack must be empty again.
    pub fn resume(&mut self, guard: SuspendGuard) {
        debug_assert!(
            self.frames.is_empty(),
            "frames left open under a suspension"
        );
        debug_assert_eq!(
            self.suspended.len(),
            guard.depth,
            "suspensions end innermost first"
        );
        if let Some(frames) = self.suspended.pop() {
            self.frames = frames;
        }
    }

    /// Whether an open frame or commit holds state an irrevocable operation on `level` could couple with.
    pub fn overlaps(&self, level: Dim) -> bool {
        self.open_frames().any(|frame| {
            frame.levels.iter().any(|journal| journal.key.dim == level)
                || frame.rand_sequences.is_some()
                // Players are not keyed by level, so any before-image may belong to one in `level`.
                || !frame.players.is_empty()
                || !frame.player_health.is_empty()
                || !frame.player_attachments.is_empty()
                || !frame.snapshot_journals.is_empty()
        }) || self
            .committing
            .iter()
            .any(|commit| commit.level.dim == level && commit.state != entities::TellState::Sealed)
    }

    /// `IrrevocableGate::admit` over `affects`; `require_empty_stack` refuses while any frame is open or any commit is told.
    pub fn admit_irrevocable(
        &self,
        affects: crate::game::irrevocable_gate::Affects,
        require_empty_stack: bool,
        pin_check: &dyn Fn(crate::game::irrevocable_gate::LevelInstance) -> bool,
    ) -> Result<(), crate::game::irrevocable_gate::Refusal> {
        let probe = TransactionSettlementProbe {
            tx: self,
            affects,
            require_empty_stack,
            pin_check,
        };
        crate::game::irrevocable_gate::IrrevocableGate::admit(&probe, |probe| probe.affects.clone())
            .map(|_| ())
    }

    /// Whether a root commit is running or still has joins and leaves to tell.
    pub fn is_committing(&self) -> bool {
        matches!(self.closing, Some(TransactionLifecycle::RootClosing))
            || self
                .committing
                .iter()
                .any(|commit| commit.state != entities::TellState::Sealed)
    }

    /// The innermost commit of `key` that still takes work.
    pub fn committing_in(&mut self, key: LevelKey) -> Option<&mut entities::Committing> {
        entities::committing_in(&mut self.committing, key)
    }

    pub(in crate::game) fn insert_scratch(
        &mut self,
        entry: scratch::Scratch,
    ) -> mod_api::ScratchSlot {
        let slot = mod_api::ScratchSlot::fresh();
        self.scratch.insert(slot.id(), entry);
        slot
    }

    /// Counts a player storage write, frame or no frame.
    pub fn note_player_write(&mut self) {
        self.player_writes = self.player_writes.wrapping_add(1);
        self.writes = self.writes.wrapping_add(1);
    }

    pub fn journal_modifier_changes(&mut self, key: LevelKey, id: u32, changes: ModifierChanges) {
        if let Some(journal) = self.level_mut(key) {
            journal
                .modifier_changes
                .entry(id)
                .or_default()
                .merge(changes);
        }
    }

    pub fn keep_explicit_modifier_write(
        &mut self,
        key: LevelKey,
        mob: u32,
        attribute: &str,
        id: &str,
    ) {
        for journal in self
            .iter_mut()
            .filter_map(|frame| frame.levels.get_mut(key))
        {
            if let Some(changes) = journal.modifier_changes.get_mut(&mob) {
                changes.keep_explicit_write(attribute, id);
            }
            for (_, kept) in journal
                .effect_modifiers
                .iter_mut()
                .filter(|(owner, _)| *owner == mob)
            {
                kept.keep_explicit_write(attribute, id);
            }
        }
    }

    /// Keep a resident row just before its first write, without relinquishing the loan.
    pub fn journal_block_entity_loan(
        &mut self,
        key: LevelKey,
        pos: Pos,
        loan: &sunrise_level::block_entities::BlockEntityLoan<'_>,
        chunks: &sunrise_level::chunk_map::ChunkMap,
        name: Option<&sunrise_core::nbt::Tag>,
        hopper: Option<HopperState>,
    ) {
        self.writes = self.writes.wrapping_add(1);
        if let Some(journal) = self.level_mut(key) {
            journal.block_entities.entry(pos).or_insert_with(|| Kept {
                entity: Some(BlockEntity::Mod(Box::new(loan.entity.clone()))),
                client_update_fields: loan.entity.snapshot_client_update_fields(),
                taken: None,
                generation: Some(loan.identity.generation),
                attachments: loan.attachments.cloned(),
                hopper,
                name: name.cloned(),
                extras: BlockEntityExtras::capture(chunks, pos),
                contents_watches: loan.contents_watches.snapshot(loan.identity),
            });
        }
    }

    /// Keeps a world-resident holder's attachments and chunk dirty mark in the open transaction.
    pub fn journal_world_attachments(
        &mut self,
        key: LevelKey,
        world: &World,
        hoppers: &HashMap<Pos, HopperState>,
        holder: Holder,
    ) {
        if matches!(holder, Holder::BlockEntity(_)) {
            self.writes = self.writes.wrapping_add(1);
        }
        let Some(journal) = self.level_mut(key) else {
            return;
        };
        journal
            .level_save_gate
            .get_or_insert_with(SaveGateLease::enter);
        let chunk = match holder {
            Holder::BlockEntity([x, _, z]) => Some((x >> 4, z >> 4)),
            Holder::Chunk(chunk) => Some((chunk[0], chunk[1])),
            _ => None,
        };
        if let Some(chunk) = chunk {
            journal
                .chunk_marks
                .entry(chunk)
                .or_insert_with(|| world.modified.mark(chunk));
        }
        if let Holder::BlockEntity([x, y, z]) = holder {
            let pos = (x, y, z);
            journal
                .block_entities
                .entry(pos)
                .or_insert_with(|| Kept::capture(world, hoppers, pos));
            return;
        }
        if !matches!(holder, Holder::Chunk(_) | Holder::Level)
            || journal.attachments.contains_key(&holder)
        {
            return;
        }
        let Ok(existing) = super::mod_api_host::world_attachment_ref(world, holder) else {
            return;
        };
        let kept = match existing {
            Some(map) => KeptAttachments {
                contents: map.clone(),
                indexed: map.has_index_binding(),
            },
            None => KeptAttachments {
                contents: Attachments::default(),
                indexed: false,
            },
        };
        journal.attachments.insert(holder, kept);
    }

    pub fn mark_scoped_menu_write(
        &mut self,
        key: LevelKey,
        chunk: (i32, i32),
        modified: &mut ModifiedChunks,
    ) {
        if let Some(journal) = self.level_mut(key) {
            journal.save_chunks.insert(chunk);
        } else {
            modified.insert(chunk);
        }
    }

    /// Keep the first write to each field of a live general-entity subject.
    pub fn journal_general_entity(
        &mut self,
        key: LevelKey,
        entity: EntityKey,
    ) -> Option<&mut KeptGeneralEntity> {
        Some(
            self.level_mut(key)?
                .general_entities
                .entry(entity)
                .or_default(),
        )
    }

    pub fn journal_living_cold(
        &mut self,
        level: LevelKey,
        key: EntityKey,
        before: impl FnOnce() -> Option<crate::game::resident_state::LivingCold>,
    ) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        let Some(token) = frame.frame else {
            return;
        };
        frame.levels.entry(level);
        let undo = match self.living_undo.iter().rposition(|u| u.frame == token) {
            Some(at) => &mut self.living_undo[at],
            None => {
                self.living_undo.push(LivingUndoFrame::new(token));
                self.living_undo
                    .last_mut()
                    .expect("living undo frame just pushed")
            }
        };
        undo.living.entry((level, key)).or_insert_with(before);
    }

    pub fn journal_released_deaths(
        &mut self,
        level: LevelKey,
        before: impl FnOnce() -> Vec<crate::game::resident_memory::ReleasedDeath>,
    ) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        let Some(token) = frame.frame else {
            return;
        };
        frame.levels.entry(level);
        let undo = match self.living_undo.iter().rposition(|u| u.frame == token) {
            Some(at) => &mut self.living_undo[at],
            None => {
                self.living_undo.push(LivingUndoFrame::new(token));
                self.living_undo
                    .last_mut()
                    .expect("living undo frame just pushed")
            }
        };
        if !undo.released_deaths.iter().any(|(at, _)| *at == level) {
            undo.released_deaths.push((level, before()));
        }
    }

    pub fn take_living_undo(&mut self, frame: Option<TransactionFrame>) -> Option<LivingUndoFrame> {
        let token = frame?;
        let at = self.living_undo.iter().rposition(|u| u.frame == token)?;
        Some(self.living_undo.remove(at))
    }

    pub fn merge_living_undo_into(
        &mut self,
        outer: Option<TransactionFrame>,
        mut child: LivingUndoFrame,
    ) {
        let Some(token) = outer else {
            return;
        };
        if let Some(at) = self.living_undo.iter().rposition(|u| u.frame == token) {
            self.living_undo[at].merge_child(child);
        } else {
            child.frame = token;
            self.living_undo.push(child);
        }
    }

    pub(in crate::game) fn prune_living_undo(&mut self) {
        if self.living_undo.is_empty() {
            return;
        }
        let live: Vec<TransactionFrame> =
            self.open_frames().filter_map(|frame| frame.frame).collect();
        self.living_undo.retain(|u| live.contains(&u.frame));
    }

    /// The journaled-write epoch.
    pub fn writes(&self) -> u64 {
        self.writes
    }
    /// The journaled-write epoch of players' own state.
    pub fn player_writes(&self) -> u64 {
        self.player_writes
    }

    /// Return a settled lightweight frame to the pool, keeping its map capacities.
    #[inline]
    pub fn recycle_frame(&mut self, mut frame: Box<Frame>) {
        if self.free_frames.len() >= 8 {
            return;
        }
        frame.frame = None;
        frame.parent_attachment_query_scope = 0;
        frame.packets = None;
        frame.action = None;
        frame.actions = Default::default();
        frame.after.clear();
        frame.armed_caches.clear();
        frame.levels.recycle_all();
        self.free_frames.push(frame);
    }
}

/// The suspension `OpenTransactions::suspend` began; `resume` ends it.
#[must_use = "the suspended frames stay parked until they are resumed"]
pub struct SuspendGuard {
    depth: usize,
}

/// Resumes the suspended frames when an irrevocable operation ends, however it ends.
pub struct Suspended<'a, 'g, S: crate::game::SideGame<'g>> {
    pub game: &'a mut S,
    pub lp: &'a mut crate::game::Turn<S::TurnSide>,
    parked: Option<SuspendGuard>,
    parked_score: Option<crate::game::scoreboard_common::SuspendedScoreFrames>,
    capture: Option<sunrise_sim::lan::conn::transaction_packets::SuspendedCapture>,
    resource: std::marker::PhantomData<fn(&'g ()) -> &'g ()>,
}

impl<'g, S: crate::game::SideGame<'g>> Drop for Suspended<'_, 'g, S> {
    fn drop(&mut self) {
        let Some(parked) = self.parked.take() else {
            return;
        };
        let abandoned = !self.game.transactions.is_empty();
        let mut cleanup = None;
        if abandoned {
            log::warn!("Sunrise: aborted a transaction left open by an irrevocable operation");
            while !self.game.transactions.is_empty() {
                let open = self.game.transactions.len();
                let (game, lp) = (&mut *self.game, &mut *self.lp);
                let closed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = game.close_storage_transaction(&mut *lp, false);
                }));
                if let Err(payload) = closed {
                    cleanup.get_or_insert(payload);
                    // A close that panicked before popping its frame would loop forever.
                    if self.game.transactions.len() >= open {
                        self.game.transactions.frames.truncate(open - 1);
                        self.game.transactions.prune_living_undo();
                    }
                    let depth = self.game.transactions.len();
                    self.game.score.truncate_frames(depth);
                }
            }
        }
        self.game.transactions.resume(parked);
        if let Some(parked_score) = self.parked_score.take() {
            let common = self.game.common_mut();
            common.score.resume_frames(
                parked_score,
                common
                    .transactions
                    .frames
                    .iter_mut()
                    .chain(common.transactions.suspended.iter_mut().flatten())
                    .map(|frame| &mut frame.board),
            );
        }
        drop(self.capture.take());
        if let Some(payload) = cleanup
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(payload);
        }
        debug_assert!(
            !abandoned || std::thread::panicking(),
            "frames left open under a suspension"
        );
    }
}

/// Puts the closing phase back when a close ends, however it ends.
pub struct ClosingPhase<'a, 'g, S: crate::game::SideGame<'g>> {
    pub game: &'a mut S,
    pub(in crate::game) outer: Option<TransactionLifecycle>,
    resource: std::marker::PhantomData<fn(&'g ()) -> &'g ()>,
}

impl<'a, 'g, S: crate::game::SideGame<'g>> ClosingPhase<'a, 'g, S> {
    #[inline(always)]
    pub fn new(game: &'a mut S, outer: Option<TransactionLifecycle>) -> Self {
        Self {
            game,
            outer,
            resource: std::marker::PhantomData,
        }
    }
}

impl<'g, S: crate::game::SideGame<'g>> Drop for ClosingPhase<'_, 'g, S> {
    fn drop(&mut self) {
        self.game.transactions.closing = self.outer;
    }
}

pub struct KeptBlock {
    pub state: BlockStateId,
    pub replay: Option<BlockReplay>,
    pub strict: bool,
}

/// A block entity row taken out of its cell, with the generation it had and the loot roll it still owed.
pub struct RemovedRow {
    pub row: Box<BlockEntity>,
    pub generation: u64,
    pub pending_loot: Option<sunrise_level::chunk::PendingContainerLoot>,
}

pub fn take_replay_row(world: &mut World, pos: Pos) -> Option<RemovedRow> {
    let generation = world.block_entities.generation(&pos);
    let (row, generation) = world.block_entities.remove(&pos).zip(generation)?;
    let pending_loot = (world.chunks.get(&(pos.0 >> 4, pos.2 >> 4)))
        .and_then(|chunk| chunk.saved.as_ref())
        .and_then(|saved| saved.pending_loot.get(&pos).cloned());
    Some(RemovedRow {
        row: Box::new(row),
        generation,
        pending_loot,
    })
}

/// Whether a block write staged the block entity its new state needs, before the commit publishes it.
pub enum BlockEntityCreation {
    /// This step stages no row.
    Unstaged,
    /// A factory ran at write time; no generation records an explicit absence.
    Staged { generation: Option<u64> },
}

pub struct BlockStep {
    pub pos: Pos,
    pub to: BlockStateId,
    pub replay: BlockReplay,
    pub placement: bool,
    pub creation: BlockEntityCreation,
}

pub struct StrictBlockStep {
    pub to: BlockStateId,
    pub created_generation: Option<u64>,
    /// A strict replacement ends the old block's connection-group lifetime.
    pub clear_connection_group: bool,
}

pub type StrictBlockSteps = indexmap::IndexMap<Pos, StrictBlockStep>;

#[derive(Clone, Copy)]
pub struct BlockReplay {
    pub state: BlockStateId,
    pub flags: i32,
    /// Replay LevelWriteHost writes through the direct host's block-entity creation path.
    pub level_host: bool,
    /// A level-host write only hid the entity from other reads. At commit
    /// the real Level.setBlock still has to run its removal side effects.
    pub replay_removal: bool,
    /// Any tentative write at this position replaced the block with one that does not keep
    /// connection groups (`!Behaviours::keeps_block_entity`), even if a later write returned
    /// it to a compatible block.
    pub clear_connection_group: bool,
}

/// Preserve requested updates, and suppress an effect only if every write
/// suppressed it. Other bits describe the final write (e.g. moved by piston).
pub(in crate::game) fn merge_block_update_flags(earlier: i32, later: i32) -> i32 {
    const REQUESTED: i32 =
        flags::UPDATE_NEIGHBORS | flags::UPDATE_CLIENTS | flags::UPDATE_IMMEDIATE;
    const SUPPRESSED: i32 = flags::UPDATE_INVISIBLE
        | flags::UPDATE_KNOWN_SHAPE
        | flags::UPDATE_SUPPRESS_DROPS
        | flags::UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE
        | flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS
        | flags::UPDATE_SKIP_ON_PLACE;
    ((earlier | later) & REQUESTED)
        | ((earlier & later) & SUPPRESSED)
        | (later & !(REQUESTED | SUPPRESSED))
}

/// Before-images of the fields a general-entity scope wrote, at one depth.
#[derive(Default)]
pub struct KeptGeneralEntity {
    pub velocity: Option<Vec3>,
    pub rotation: Option<[f32; 2]>,
    pub fall_distance: Option<f64>,
}

impl KeptGeneralEntity {
    /// Each field keeps its first image.
    pub(in crate::game) fn merge(&mut self, child: Self) {
        self.velocity = self.velocity.or(child.velocity);
        self.rotation = self.rotation.or(child.rotation);
        self.fall_distance = self.fall_distance.or(child.fall_distance);
    }
}

/// A cart's or chest boat's item list before a transaction first wrote it, with the loot roll still pending then.
pub struct KeptEntitySlots {
    pub slots: Vec<Option<ItemStack>>,
    pub loot: Option<sunrise_sim::save::PendingContainerLoot>,
}

impl From<Vec<Option<ItemStack>>> for KeptEntitySlots {
    fn from(slots: Vec<Option<ItemStack>>) -> Self {
        Self { slots, loot: None }
    }
}

/// A slot's stack before a transaction first wrote it, and the generation of the block entity
/// it belongs to: an abort puts it back only into that same block entity, never into one that
/// replaced it.
pub struct KeptSlot {
    pub stack: Option<ItemStack>,
    pub generation: Option<u64>,
}

/// A mod block entity's `energy` tag before a transaction first moved energy through it, and the
/// generation of the block entity it belongs to.
pub struct KeptEnergy {
    pub energy: Option<sunrise_core::nbt::Tag>,
    pub generation: Option<u64>,
}

/// The body a player journal entry was taken from: a guest's exact body, or the console's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyGuard {
    Row(sunrise_sim::lan::bodies::PlayerBodyId),
    Console(sunrise_sim::lan::player_record::PlayerBody),
}

/// The menu window a menu journal entry was taken from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowGuard {
    pub conn: u32,
    pub window: i32,
    pub generation: u64,
}

/// A player effect's target as it was at enqueue: record, body, level and eye.
#[derive(Clone, Copy, Debug)]
pub struct PlayerCapture {
    pub player: PlayerKey,
    pub body: BodyGuard,
    pub level: LevelKey,
    pub eye: [f64; 3],
}

pub struct KeptAttachments {
    pub contents: Attachments,
    pub indexed: bool,
}

pub struct Kept {
    pub entity: Option<BlockEntity>,
    /// The pre-write batch, stored apart from the entity clone's fresh identity.
    pub client_update_fields: Option<sunrise_core::nbt::Compound>,
    pub taken: Option<sunrise_level::block_entities::TakenLeaseSnapshot>,
    pub generation: Option<u64>,
    /// None where it had no map: an abort removes one a write made.
    pub attachments: Option<Attachments>,
    pub hopper: Option<HopperState>,
    /// The custom name Sunrise keeps beside the model (`World::block_names`).
    pub name: Option<sunrise_core::nbt::Tag>,
    /// The container lock and loot table roll kept beside the model.
    pub extras: BlockEntityExtras,
    pub contents_watches: Vec<(Pos, u64)>,
}

impl Kept {
    pub fn capture(
        world: &sunrise_level::world::World,
        hoppers: &HashMap<Pos, HopperState>,
        pos: Pos,
    ) -> Self {
        let entity = world.block_entities.get(&pos);
        Self {
            entity: entity.cloned(),
            taken: world.block_entities.taken_lease_snapshot(&pos),
            client_update_fields: match entity {
                Some(BlockEntity::Mod(entity)) => entity.snapshot_client_update_fields(),
                _ => None,
            },
            generation: world.block_entities.generation(&pos),
            attachments: world.block_entities.attachments(pos).cloned(),
            hopper: hoppers.get(&pos).copied(),
            name: world.block_names.get(&pos).cloned(),
            extras: world.block_entity_extras(pos),
            contents_watches: world
                .block_entities
                .identity(pos)
                .map_or_else(Vec::new, |observer| {
                    world.block_entities.contents_watches.snapshot(observer)
                }),
        }
    }

    pub fn capture_client(world: &sunrise_level::world::World, pos: Pos) -> Self {
        let entity = world.block_entities.get(&pos);
        Self {
            entity: entity.cloned(),
            taken: world.block_entities.taken_lease_snapshot(&pos),
            client_update_fields: match entity {
                Some(BlockEntity::Mod(entity)) => entity.snapshot_client_update_fields(),
                _ => None,
            },
            generation: world.block_entities.generation(&pos),
            attachments: world.block_entities.attachments(pos).cloned(),
            hopper: None,
            name: world.block_names.get(&pos).cloned(),
            extras: world.block_entity_extras(pos),
            contents_watches: world
                .block_entities
                .identity(pos)
                .map_or_else(Vec::new, |observer| {
                    world.block_entities.contents_watches.snapshot(observer)
                }),
        }
    }

    pub fn restore_client(self, world: &mut sunrise_level::world::World, removed: bool, pos: Pos) {
        let current = world.block_entities.generation(&pos);
        let replaced = current != self.generation;
        if replaced && current.is_some() {
            world.block_entities.remove(&pos);
        }
        if let (Some(BlockEntity::Mod(entity)), Some(fields)) =
            (&self.entity, self.client_update_fields)
        {
            entity.set_client_update_fields(fields);
        }
        match (self.entity, world.block_entities.get_mut(&pos)) {
            (Some(entity), Some(now)) => {
                *now = entity;
                world
                    .block_entities
                    .restore_generation(pos, self.generation.unwrap());
            }
            (Some(entity), None) if replaced || removed => {
                let generation = self.generation.unwrap();
                world.block_entities.insert(pos, entity);
                world.block_entities.restore_generation(pos, generation);
                world.block_entities.reattach_retired(pos, generation);
            }
            (None, None) if replaced && let Some(taken) = self.taken => {
                let entities = &mut world.block_entities;
                entities.restore_taken_lease(pos, taken);
                entities.reattach_retired(pos, self.generation.unwrap());
            }
            _ => {}
        }
        world
            .block_entities
            .put_back_attachments(pos, self.generation, self.attachments);
        match self.name {
            Some(name) => world.block_names.insert(pos, name),
            None => world.block_names.remove(&pos),
        };
        let chunk = (pos.0 >> 4, pos.2 >> 4);
        let mark = world.modified.mark(chunk);
        world.set_block_entity_extras(pos, self.extras);
        world.modified.restore(chunk, mark);
        if let Some(observer) = world.block_entities.identity(pos)
            && Some(observer.generation) == self.generation
        {
            world
                .block_entities
                .contents_watches
                .restore(observer, self.contents_watches);
        }
    }
}

pub struct KeptPlayerHealth {
    pub data: sunrise_world::synced_floats::SyncedFloats,
    pub events_len: usize,
    pub dead: bool,
    pub guest: Option<(u32, bool, u32)>,
}

pub struct KeptMobHealth {
    pub absorption: f32,
    pub health: f32,
    pub sync: SyncBits,
    pub death_time: i32,
    pub death_canceled: bool,
    pub processed: bool,
}

pub struct KeptMobEffects {
    pub active: Vec<StoredEffect>,
    pub chains: Vec<EffectInstance>,
    pub ambient: Vec<&'static str>,
    pub hidden: Vec<&'static str>,
    pub dirty: bool,
}

#[derive(Clone)]
pub struct KeptPlayer {
    pub inventory: Vec<Option<ItemStack>>,
    pub armor: [Option<ItemStack>; 4],
    pub offhand: Option<ItemStack>,
    pub equipment: Equipment,
    pub carried: Option<ItemStack>,
}

/// The raw slots before the first write, with a mob's separate gear overlay.
/// Projecting the slots here would bake the overlay into the resident stacks.
pub enum KeptEquipment {
    Mob {
        slots: Box<Equipment>,
        gear: Option<Box<Gear>>,
    },
    Stand(Box<Equipment>),
}

pub struct KeptClick {
    pub conn: u32,
    pub drag: Option<(u8, Vec<usize>)>,
    pub craft: Option<sunrise_sim::lan::menu::ModCraft>,
    pub slot_changed_seen: Option<Vec<Option<ItemStack>>>,
    pub owned: Option<(u64, Box<sunrise_sim::menu::Menu>)>,
    pub machine: Option<(i32, Box<sunrise_sim::menu::Menu>)>,
    pub places: Option<super::native_menu_values::MenuSlotPlaces>,
}

#[derive(Clone)]
pub struct KeptMenus {
    pub craft_grid: [Option<ItemStack>; 4],
}

/// What a write tells the world, at the root commit.
#[derive(Clone, Copy)]
pub struct RemovedBlockEntityEffects {
    pub pos: Pos,
    pub state: BlockStateId,
    pub sculk: bool,
    pub jukebox: bool,
    pub beacon: bool,
    pub gateway: bool,
    pub had_shapes: bool,
}

pub enum StorageSettlement {
    Committed(Option<scratch::Scratch>),
    Aborted,
    Refused,
}

impl StorageSettlement {
    /// The frame settled as asked: a commit or an abort, not a refused commit.
    pub fn is_clean(&self) -> bool {
        !matches!(self, Self::Refused)
    }

    pub fn failure_summary(&self) -> &'static str {
        match self {
            Self::Committed(_) => "committed",
            Self::Aborted => "aborted",
            Self::Refused => "the commit was refused",
        }
    }
}

/// RAII guard for one open transaction frame. Dropping it without `close` aborts this frame
/// and any nested frames still open inside it.
pub struct StorageScope<'a, 'g, S: crate::game::SideGame<'g>> {
    pub game: &'a mut S,
    pub(in crate::game) frame: Option<TransactionFrame>,
    resource: std::marker::PhantomData<fn(&'g ()) -> &'g ()>,
    pub lp: &'a mut crate::game::Turn<S::TurnSide>,
}

impl<'g, S: crate::game::SideGame<'g>> StorageScope<'_, 'g, S> {
    pub fn close(mut self, commit: bool) -> Option<StorageSettlement> {
        self.frame
            .take()
            .and_then(|frame| self.game.close_storage_frame(&mut *self.lp, frame, commit))
    }
}

impl<'a, 'g, S: crate::game::SideGame<'g>> StorageScope<'a, 'g, S> {
    #[inline(always)]
    pub(in crate::game) fn new(
        game: &'a mut S,
        lp: &'a mut crate::game::Turn<S::TurnSide>,
        frame: Option<TransactionFrame>,
    ) -> Self {
        Self {
            game,
            frame,
            resource: std::marker::PhantomData,
            lp,
        }
    }
}

impl<'g, S: crate::game::SideGame<'g>> Drop for StorageScope<'_, 'g, S> {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            let _ = self.game.close_storage_frame(&mut *self.lp, frame, false);
        }
    }
}

pub trait TransactionsGameExt<'g>: crate::game::SideGame<'g> {
    /// Actual transaction/restore events for storage-attempt regression traces.
    #[cfg(any(test, feature = "test-support"))]
    fn trace_storage_attempt(&self, entry: String) {
        if let Some(trace) = &self.transactions.trace {
            trace.lock().unwrap().push(entry);
        }
    }
    /// Pending payloads in the innermost transaction (before publication).
    #[cfg(test)]
    fn pending_transaction_payloads(&self) -> usize {
        self.transactions
            .last()
            .unwrap()
            .after
            .iter()
            .filter(|tagged| matches!(tagged.after, After::Payload(_)))
            .count()
    }
    /// Pending item-stat effects in the innermost transaction (before publication).
    #[cfg(any(test, feature = "test-support"))]
    fn pending_transaction_item_stats(&self) -> usize {
        self.transactions
            .last()
            .unwrap()
            .after
            .iter()
            .filter(|tagged| matches!(tagged.after, After::Effect(DeferredEffect::ItemStat { .. })))
            .count()
    }

    /// Opens a transaction and gives back its frame identity.
    fn open_storage_transaction(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> TransactionFrame {
        mod_api::__private::game::CallbackOwner::call_host(|| {
            let frame = self.transactions.next_frame();
            let level = LevelKey::of(&lp.common.lv);
            let entities = &mut lp.common.lv.world.block_entities;
            self.common_mut()
                .transactions
                .hold_retirement(level, entities);
            let common = self.common_mut();
            let parent_attachment_query_scope = common.transactions.attachment_query_scopes.enter();
            common
                .transactions
                .open_frame(frame, parent_attachment_query_scope);
            common.score.open_frame();
            for slot in &common.transactions.retained_original_attachments {
                slot.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .open_frame(frame);
            }
            #[cfg(any(test, feature = "test-support"))]
            self.trace_storage_attempt("open".into());
            frame
        })
    }
    /// Closes `frame`, first aborting every transaction opened inside it and left open, so a
    /// scope closing its own is never stranded behind an abandoned child.
    fn close_storage_frame(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        frame: TransactionFrame,
        commit: bool,
    ) -> Option<StorageSettlement> {
        mod_api::__private::game::CallbackOwner::close_host_transaction(commit, |commit| {
            let at = self
                .transactions
                .iter()
                .rposition(|open| open.frame == Some(frame))?;
            if self.transactions.len() > at + 1 {
                log::warn!("Sunrise: aborted a transaction left open inside the one being closed");
            }
            while self.transactions.len() > at + 1 {
                let _ = self.close_storage_transaction(lp, false);
            }
            self.close_storage_transaction(lp, commit)
        })
    }
    /// An engine batch opens a frame only when it has a callback to journal.
    fn storage_scope_guard<'a>(
        &'a mut self,
        lp: &'a mut crate::game::Turn<Self::TurnSide>,
        open: bool,
    ) -> StorageScope<'a, 'g, Self> {
        let frame = open.then(|| self.open_storage_transaction(&mut *lp));
        StorageScope::new(self, lp, frame)
    }

    /// The trident tick opens a frame at contact, then closes it after applying the
    /// decision. The same guard aborts an open frame if dispatch or apply unwinds.
    fn with_late_storage_scope<R>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl FnOnce(
            &mut Self,
            &mut crate::game::Turn<Self::TurnSide>,
            &mut Option<TransactionFrame>,
        ) -> R,
    ) -> R {
        let mut scope = self.storage_scope_guard(lp, false);
        f(&mut *scope.game, &mut *scope.lp, &mut scope.frame)
    }

    /// Runs `f` with every open frame suspended, as outside any transaction; the frames return however `f` ends.
    fn while_suspended<R>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl FnOnce(&mut Self, &mut crate::game::Turn<Self::TurnSide>) -> R,
    ) -> R {
        let common = self.common_mut();
        let has_saved_boards = common
            .transactions
            .open_frames()
            .any(|frame| frame.board.is_some());
        let parked = common.transactions.suspend();
        let parked_score = common.score.suspend_frames(has_saved_boards);
        let guard = Suspended {
            game: self,
            lp,
            parked: Some(parked),
            parked_score: Some(parked_score),
            capture: Some(sunrise_sim::lan::conn::transaction_packets::suspend_capture()),
            resource: std::marker::PhantomData,
        };
        f(&mut *guard.game, &mut *guard.lp)
    }

    /// Runs `f` inside a new (or nested) storage transaction, committing iff `f` returns
    /// `(out, true)` and aborting on `false` or unwind.
    fn storage_scope<R>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl FnOnce(&mut Self, &mut crate::game::Turn<Self::TurnSide>, TransactionFrame) -> (R, bool),
    ) -> R {
        self.run_storage_scope(lp, f).0
    }

    /// Also returns the frame's own detached scratch row when it commits.
    fn run_storage_scope<R>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl FnOnce(&mut Self, &mut crate::game::Turn<Self::TurnSide>, TransactionFrame) -> (R, bool),
    ) -> (R, StorageSettlement) {
        let frame = self.open_storage_transaction(lp);
        let guard = StorageScope::new(self, lp, Some(frame));
        let (out, commit) = f(&mut *guard.game, &mut *guard.lp, frame);
        let settled = guard.close(commit).unwrap_or(if commit {
            StorageSettlement::Refused
        } else {
            StorageSettlement::Aborted
        });
        (out, settled)
    }
    /// Runs `f` inside a new (or nested) storage transaction, lending a scoped
    /// [`TransactionContext`]; commits on `Ok` and aborts on `Err` or unwind.
    fn storage_transaction<T, E>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl for<'loan> FnOnce(
            &'loan mut Self,
            &'loan mut crate::game::Turn<Self::TurnSide>,
            &'loan TransactionContext,
        ) -> Result<T, E>,
    ) -> Result<T, E> {
        self.storage_scope(lp, |game, lp, frame| {
            let outcome = frame.lend(|tx| f(game, lp, tx));
            let commit = outcome.is_ok();
            (outcome, commit)
        })
    }
    /// Runs `f` inside a new (or nested) storage transaction and reports whether a requested
    /// commit was refused and rolled back.
    fn storage_transaction_settled<T, E>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl for<'loan> FnOnce(
            &'loan mut Self,
            &'loan mut crate::game::Turn<Self::TurnSide>,
            &'loan TransactionContext,
        ) -> Result<T, E>,
    ) -> Result<T, mod_api::TransactionError<E>> {
        let (outcome, settled) = self.run_storage_scope(lp, |game, lp, frame| {
            let outcome = frame.lend(|tx| f(game, lp, tx));
            let commit = outcome.is_ok();
            (outcome, commit)
        });
        match (outcome, settled) {
            (Ok(value), StorageSettlement::Committed(_)) => Ok(value),
            (Ok(_), StorageSettlement::Refused | StorageSettlement::Aborted) => {
                Err(mod_api::TransactionError::CommitRefused)
            }
            (Err(error), _) => Err(mod_api::TransactionError::Aborted(error)),
        }
    }
    /// Runs an API scope and reports actual settlement, not just the callback's intent.
    fn scoped_storage<T>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        f: impl for<'loan> FnOnce(
            &'loan mut Self,
            &'loan mut crate::game::Turn<Self::TurnSide>,
            &'loan TransactionContext,
        ) -> Option<T>,
    ) -> Result<Option<T>, TransactionScopeError> {
        let (outcome, settled) = self.run_storage_scope(lp, |game, lp, frame| {
            let outcome = frame.lend(|tx| f(game, lp, tx));
            let commit = outcome.is_some();
            (outcome, commit)
        });
        match settled {
            StorageSettlement::Committed(_) => Ok(outcome),
            StorageSettlement::Aborted => Ok(None),
            StorageSettlement::Refused => Err(TransactionScopeError::CommitRefused),
        }
    }
    /// Whether at least one storage transaction is currently open.
    fn has_open_transaction(&self) -> bool {
        !self.transactions.is_empty()
    }
    /// The innermost open storage transaction's frame identity, if any.
    fn current_storage_frame(&self) -> Option<TransactionFrame> {
        self.transactions.last().and_then(|level| level.frame)
    }
    /// Whether `tx` is the live loan for this game's innermost open transaction.
    fn transaction_context_is_current(&self, tx: &TransactionContext) -> bool {
        self.current_storage_frame()
            .is_some_and(|frame| frame.matches(tx))
    }
    /// `transaction_lifecycle`: the close running, else whether one is open.
    fn transaction_lifecycle(&self) -> TransactionLifecycle {
        match self.transactions.closing {
            Some(closing) => closing,
            None if self.transactions.is_empty() => TransactionLifecycle::None,
            None => TransactionLifecycle::Open,
        }
    }
    /// Closes the innermost transaction, delegating to the active role's handler.
    fn close_storage_transaction(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        commit: bool,
    ) -> Option<StorageSettlement> {
        self.side_tx_close_storage_transaction(lp, commit)
    }
    /// Aborts abandoned frames before the next operation can join them. Call only when
    /// there is no caller-owned frame; the tick start also uses this as a backstop.
    fn abort_open_transactions(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        while !self.transactions.is_empty() {
            let _ = self.close_storage_transaction(lp, false);
        }
        // If called during a root close, the enclosing close still owns retirement.
        if self.transactions.closing.is_none() {
            lp.common.lv.world.block_entities.publish_retirement();
        }
    }

    /// `ComposterWrapper.transactionalRandom`: snapshot only the position's private owner,
    /// including its initial state on a first access that later aborts.
    fn take_composter_random(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
    ) -> LevelRandom {
        let chunk = (pos[0] >> 4, pos[2] >> 4);
        let at = (pos[0], pos[1], pos[2]);
        let random = lp
            .common
            .lv
            .composter_randoms
            .get_mut(&chunk)
            .and_then(|streams| streams.remove(&at))
            .unwrap_or_else(|| lp.common.lv.world.random.get().clone());
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common_mut().transactions.level_mut(key) {
            journal
                .composter_randoms
                .entry(chunk)
                .or_default()
                .entry(at)
                .or_insert_with(|| random.clone());
        }
        random
    }

    fn put_composter_random(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        random: LevelRandom,
    ) {
        lp.common
            .lv
            .composter_randoms
            .entry((pos[0] >> 4, pos[2] >> 4))
            .or_default()
            .insert((pos[0], pos[1], pos[2]), random);
    }

    /// Retire an unloading chunk's pending composter savepoints; the live streams go with the level's storage.
    fn forget_composter_chunk(&mut self, dimension: mod_api::DimensionKey, chunk: [i32; 2]) {
        let chunk = (chunk[0], chunk[1]);
        for frame in self.transactions.iter_mut() {
            for journal in frame.levels.iter_mut() {
                if journal.key.dim.key() == dimension {
                    journal.composter_randoms.remove(&chunk);
                }
            }
        }
    }
    /// Keeps a pot's saved item and loot metadata until its level commits.
    fn journal_saved_pot(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, pos: Pos) {
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        common.transactions.writes = common.transactions.writes.wrapping_add(1);
        if let Some(journal) = common.transactions.level_mut(key) {
            journal.saved_pots.entry(pos).or_insert_with(|| {
                super::spill_common::saved_entity(&lp.common.lv.world, [pos.0, pos.1, pos.2])
            });
            journal
                .level_save_gate
                .get_or_insert_with(SaveGateLease::enter);
        }
    }

    /// A level the open transaction writes keeps its removed rows' attachment maps bound until the root settles.
    fn hold_level_retirement(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        if self.transactions.is_empty() {
            return;
        }
        let level = LevelKey::of(&lp.common.lv);
        let entities = &mut lp.common.lv.world.block_entities;
        self.common_mut()
            .transactions
            .hold_retirement(level, entities);
    }
    /// Keeps the block entity at `pos` as it is if a transaction is open.
    fn journal_block_entity(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, pos: Pos) {
        self.hold_level_retirement(lp);
        self.side_tx_journal_block_entity(lp, pos);
    }
    /// Puts back a removed block entity and its generation where none stands there now.
    fn restore_removed_block_entity(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
        entity: BlockEntity,
        generation: u64,
    ) {
        let entities = &mut lp.common.lv.world.block_entities;
        if entities.get(&pos).is_none() {
            entities.insert(pos, entity);
            entities.restore_generation(pos, generation);
            entities.reattach_retired(pos, generation);
        }
    }

    /// An explicit `BlockEntityRef::remove`: true when a transaction defers its effects to the root commit, false when the caller runs them now.
    fn journal_explicit_remove_block_entity(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
        effects: RemovedBlockEntityEffects,
    ) -> bool {
        self.journal_block_entity(lp, pos);
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        let Some(frame) = common.transactions.last_mut() else {
            return false;
        };
        let journal = frame.levels.entry(key);
        journal.removed_block_entities.entry(pos).or_insert(None);
        journal.no_creation.insert(pos);
        frame.push_after(AfterAt::Level(key), After::BlockEntityRemoved(effects));
        true
    }
    /// Hides the block entity from tentative reads. The first-write journal can undo all edits;
    /// the removed row itself still contains the edits that matter to removal at commit.
    fn journal_remove_block_entity(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
    ) {
        self.journal_block_entity(lp, pos);
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        let Some(journal) = common.transactions.level_mut(key) else {
            lp.common.lv.world.block_entities.remove(&pos);
            return;
        };
        let removed = take_replay_row(&mut lp.common.lv.world, pos);
        let first = journal.removed_block_entities.entry(pos).or_default();
        if first.is_none() {
            *first = removed;
        }
    }
    /// How many block entities the open transactions keep whole, and how many single slots:
    /// what a test reads to tell a slot journal from a whole capture without timing it.
    #[cfg(any(test, feature = "test-support"))]
    fn journal_kept(&self) -> (usize, usize) {
        self.transactions.iter().fold((0, 0), |acc, frame| {
            frame.levels.iter().fold(acc, |(whole, slots), journal| {
                (
                    whole + journal.block_entities.len(),
                    slots + journal.slots.len(),
                )
            })
        })
    }
    /// Keeps item slot `slot` of the block entity at `pos` as it is, if a transaction is open
    /// and keeps neither it nor the whole entity yet. Only for a write that changes that slot
    /// and nothing else of the entity (no cooldown, cooking or saved data beside it), so the
    /// journal holds one stack however large the entity's saved data is. A slot past the end of
    /// the entity's slot list (a mod's list shorter than its container) is a write that grows
    /// the list: the entity is kept whole instead, length and all.
    fn journal_block_entity_slot(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
        slot: usize,
    ) {
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        common.transactions.writes = common.transactions.writes.wrapping_add(1);
        let entity = lp.common.lv.world.block_entities.get(&pos);
        // Claiming an opaque row changes the saved compound as well as the slot.
        if entity.is_none_or(|entity| slot >= entity.slots().len())
            || matches!(entity, Some(BlockEntity::Mod(m)) if m.has_opaque_item_slot(slot))
        {
            return self.journal_block_entity(lp, pos);
        }
        let Some(journal) = common.transactions.level_mut(key) else {
            return;
        };
        if journal.block_entities.contains_key(&pos) {
            return;
        }
        journal
            .slots
            .entry((pos, slot))
            .or_insert_with(|| KeptSlot {
                stack: entity.and_then(|entity| entity.slots()[slot].clone()),
                generation: lp.common.lv.world.block_entities.generation(&pos),
            });
    }
    /// Keeps the inventory of `uuid` on its first write in the open frame.
    fn journal_player(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, uuid: u128) {
        self.side_tx_journal_player(lp, uuid);
    }
    /// Keeps `player`'s menu storage as it is if a transaction is open.
    fn journal_menus(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: mod_api::PlayerRef,
    ) {
        self.side_tx_journal_menus(lp, player);
    }

    fn journal_mount_drag(&mut self, window: MountClickWindow, before: QuickCraftDrag) {
        if let Some(frame) = self.transactions.last_mut() {
            frame.mount_drags.entry(window).or_insert(before);
        }
    }

    /// Keeps the scoreboard as it is, if a transaction is open and hasn't yet: a copy of the
    /// whole board, taken on the transaction's first scoreboard write and never otherwise, so a
    /// transaction that writes none pays nothing. An abort puts it back.
    fn journal_scoreboard(&mut self) {
        let common = self.common_mut();
        let Some(frame) = common.transactions.last_mut() else {
            return;
        };
        if frame.board.is_none() {
            frame.board = Some(common.score.board.clone());
        }
    }
    /// Keeps the slots at their first write. Equipment collection records any
    /// actual modifier edits separately; a quiet edit does not run it.
    fn journal_equipment(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, id: u32) {
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        let Some(journal) = common.transactions.level_mut(key) else {
            return;
        };
        if journal.equipment.contains_key(&id) {
            return;
        }
        let level = &lp.common.lv;
        let Some(entity) = crate::game::commands_common::entity_key_of(&level.store, id) else {
            return;
        };
        if let Some(mob) = level.bodies.mobs.get(entity).filter(|_| {
            level
                .store
                .base(entity)
                .is_some_and(|base| !base.is_removed())
        }) {
            journal.keep_equipment(id, &mob.extra.equipment, Some(&mob.extra.gear));
        } else if let Some(stand) = level.bodies.armor_stands.get(entity) {
            journal.keep_equipment(id, &stand.equipment, None);
        }
    }
    /// `drop_plain` by the player `uuid` names: at once, or at the root commit inside a transaction.
    fn drop_after_commit(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        uuid: u128,
        stack: ItemStack,
    ) {
        if self.transactions.last_mut().is_none() {
            self.drop_plain(lp, stack);
            return;
        }
        let Some(capture) = self.side_player_capture(lp, uuid) else {
            log::warn!("Sunrise: a drop for player {uuid:032x} found no record; dropped at once");
            self.drop_plain(lp, stack);
            return;
        };
        let after = After::PlayerDrop {
            player: capture.player,
            body: capture.body,
            level: capture.level,
            eye: capture.eye,
            stack,
        };
        if let Some(frame) = self.transactions.last_mut() {
            frame.push_global(after);
        }
    }
    /// Set or clear a connection group or appearance at `pos`. Inside an open Host transaction, writes
    /// storage quietly, records the prior cell so abort restores it silently, and defers
    /// remesh + client sync to root commit. Returns `false` if unloaded, out of height, or
    /// unchanged.
    fn journal_edit_connection_cell(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        edit: CellEdit,
    ) -> bool {
        let level = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        let Some(frame) = common.transactions.last_mut() else {
            return lp
                .common
                .lv
                .world
                .edit_connection_cell(pos[0], pos[1], pos[2], edit, true);
        };
        let key = (pos[0], pos[1], pos[2]);
        let old = lp.common.lv.world.connection_cell(pos[0], pos[1], pos[2]);
        let changed = lp
            .common
            .lv
            .world
            .edit_connection_cell_stored(pos[0], pos[1], pos[2], edit);
        if changed {
            frame.levels.entry(level).keep_connection_cell(key, old);
            frame.push_after(AfterAt::Level(level), After::ConnectionCell(key, edit));
        }
        changed
    }
    /// Sets the block at `pos` to `state`: in place and published at the root commit inside a transaction, else at once.
    fn journal_set_block(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> bool {
        self.journal_set_block_flags(
            lp,
            pos,
            state,
            sunrise_world::level::flags::UPDATE_ALL,
            false,
        )
    }
    /// The root commit publishes one write per position with the combined update flags.
    fn journal_set_block_flags(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
        level_host: bool,
    ) -> bool {
        if self.transactions.is_empty() {
            return self.level_set_with_flags(lp, pos, state, flags).is_ok();
        }
        self.hold_level_retirement(lp);
        let level = LevelKey::of(&lp.common.lv);
        let placement = self.captures_placement(level);
        let common = self.common_mut();
        let frame = common
            .transactions
            .last_mut()
            .expect("a transaction is open");
        let key = (pos[0], pos[1], pos[2]);
        let old = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let clears_group = !common.res.behaviours().keeps_block_entity(old, state);
        if !lp.common.lv.world.set_stored(pos[0], pos[1], pos[2], state) {
            return false;
        }
        // Mirror live `chunk_set_block_state`: replacing the block with one that does not keep
        // connection groups clears any tentative group at `pos`, while compatible state changes
        // preserve it.
        let old_cell = clears_group
            .then(|| lp.common.lv.world.connection_cell(pos[0], pos[1], pos[2]))
            .filter(|cell| !cell.is_empty());
        if old_cell.is_some() {
            lp.common.lv.world.set_connection_cell_stored(
                pos[0],
                pos[1],
                pos[2],
                ConnectionCell::default(),
            );
        }
        let journal = frame.levels.entry(level);
        journal.no_creation.remove(&key);
        let block = journal.blocks.entry(key).or_insert(KeptBlock {
            state: old,
            replay: None,
            strict: false,
        });
        let step = BlockReplay {
            state: old,
            flags,
            level_host,
            replay_removal: false,
            clear_connection_group: clears_group,
        };
        let replay = block.replay.get_or_insert(step);
        replay.flags = merge_block_update_flags(replay.flags, flags);
        replay.level_host = level_host;
        replay.clear_connection_group |= clears_group;
        if let Some(cell) = old_cell {
            journal.keep_connection_cell(key, cell);
        }
        frame.push_after(
            AfterAt::Level(level),
            After::Block(BlockStep {
                pos: key,
                to: state,
                replay: step,
                placement,
                creation: BlockEntityCreation::Unstaged,
            }),
        );
        true
    }
    /// Hide a replaced block entity from staged reads, without dropping its
    /// contents until the real write. Fluid pickup/pour instead rolls its own
    /// drops against the old entity before journalling the removal.
    fn journal_block_replacement(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, pos: Pos) {
        let level = LevelKey::of(&lp.common.lv);
        let placement = self.captures_placement(level)
            || lp
                .common
                .lv
                .world
                .block_entities
                .generation(&pos)
                .is_some_and(|generation| self.is_placement_entity(lp, pos, generation));
        self.journal_remove_block_entity(lp, pos);
        if placement {
            lp.common.lv.world.block_names.remove(&pos);
            lp.common.lv.world.forget_block_entity_source(pos);
            self.side_tx_invalidate_placement_hopper(lp, pos);
        }
        let common = self.common_mut();
        let Some(frame) = common.transactions.last_mut() else {
            return;
        };
        if let Some(Tagged {
            at: AfterAt::Level(at),
            after: After::Block(step),
        }) = frame.after.last_mut()
            && *at == level
            && step.pos == pos
        {
            step.replay.replay_removal = true;
        }
        if let Some(replay) = frame
            .levels
            .get_mut(level)
            .and_then(|journal| journal.blocks.get_mut(&pos))
            .and_then(|block| block.replay.as_mut())
        {
            replay.replay_removal = true;
        }
    }

    /// Stages the block entity of the block just written at `pos`; the write must be the last one queued.
    fn journal_stage_block_entity(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
        entity: Option<BlockEntity>,
    ) {
        if let Some(entity) = entity {
            self.journal_block_entity(lp, pos);
            lp.common.lv.world.block_names.remove(&pos);
            lp.common
                .lv
                .world
                .forget_block_entity_source_unmodified(pos);
            lp.common.lv.world.block_entities.insert(pos, entity);
        }
        let level = LevelKey::of(&lp.common.lv);
        let generation = lp.common.lv.world.block_entities.generation(&pos);
        let common = self.common_mut();
        if let Some(journal) = common.transactions.level_mut(level) {
            journal.no_creation.insert(pos);
        }
        let staged = common
            .transactions
            .last_mut()
            .and_then(|frame| frame.after.last_mut());
        let Some(Tagged {
            at: AfterAt::Level(at),
            after: After::Block(step),
        }) = staged
        else {
            debug_assert!(false, "factory staging follows the journaled block write");
            log::error!("Sunrise: block entity staged without its block write at {pos:?}");
            return;
        };
        debug_assert!(*at == level && step.pos == pos);
        step.creation = BlockEntityCreation::Staged { generation };
    }

    fn begin_placement_capture(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common_mut().transactions.level_mut(key) {
            journal.capture_placement = true;
        }
    }

    fn captures_placement(&self, level: LevelKey) -> bool {
        self.transactions.iter().any(|frame| {
            frame
                .levels
                .get(level)
                .is_some_and(|journal| journal.capture_placement)
        })
    }

    /// Snapshot each cell in first-write order, with its state as the listener will see it.
    fn placement_footprint(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
    ) -> Vec<(BlockPos, BlockStateId)> {
        let level = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        let Some(frame) = common.transactions.last_mut() else {
            return Vec::new();
        };
        frame.levels.entry(level).capture_placement = false;
        let mut seen = sunrise_level::fast_hash::FxHashSet::default(); // LOOKUP
        let mut writes = Vec::new();
        let mut keep = |(x, y, z)| {
            if seen.insert((x, y, z)) {
                writes.push((BlockPos::new(x, y, z), lp.common.lv.world.block(x, y, z)));
            }
        };
        for tagged in &frame.after {
            if tagged.at != AfterAt::Level(level) {
                continue;
            }
            match &tagged.after {
                After::Block(step) => keep(step.pos),
                After::BulkBlocks(_, _, _, _, steps) => steps.keys().copied().for_each(&mut keep),
                _ => {}
            }
        }
        writes
    }

    fn is_placement_entity(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        pos: Pos,
        generation: u64,
    ) -> bool {
        self.has_journaled_block_entity_creation(LevelKey::of(&lp.common.lv), pos, generation, true)
    }

    fn has_journaled_block_entity_creation(
        &self,
        level: LevelKey,
        pos: Pos,
        generation: u64,
        placement_only: bool,
    ) -> bool {
        self.transactions.iter().any(|frame| {
            frame
                .levels
                .get(level)
                .is_some_and(|journal| journal.blocks.contains_key(&pos))
                && frame.after.iter().rev().any(|tagged| {
                    tagged.at == AfterAt::Level(level)
                        && match &tagged.after {
                            After::Block(step) => {
                                step.pos == pos
                                    && (!placement_only || step.placement)
                                    && matches!(step.creation, BlockEntityCreation::Staged {
                                        generation: Some(created),
                                    } if created == generation)
                            }
                            After::BulkBlocks(_, _, _, _, steps) if !placement_only => steps
                                .get(&pos)
                                .is_some_and(|step| step.created_generation == Some(generation)),
                            _ => false,
                        }
                })
        })
    }

    /// A journaled creation is still unpublished until the enclosing transaction commits.
    fn defer_unpublished_block_entity_update(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: Pos,
    ) -> bool {
        if let Some(generation) = lp.common.lv.world.block_entities.generation(&pos)
            && self.has_journaled_block_entity_creation(
                LevelKey::of(&lp.common.lv),
                pos,
                generation,
                false,
            )
        {
            self.after_commit(lp, After::UpdatePlacedBlockEntity(pos, generation));
            return true;
        }
        false
    }

    fn journal_set_level_random(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        random: LevelRandom,
    ) {
        self.journal_level_random(lp);
        *lp.common.lv.world.random.get_mut() = random;
    }
    fn journal_level_random(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        self.journal_active_level_random(lp, LevelRandom::clone);
    }

    /// Keep an engine or restricted-writer draw from the stream currently in place.
    fn journal_active_level_random(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        before: impl FnOnce(&LevelRandom) -> LevelRandom,
    ) {
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.common_mut().transactions.level_mut(key) {
            journal.keep_level_random(|| before(lp.common.lv.world.random.get()));
        }
    }
    fn journal_orb_merge(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        orb: EntityKey,
        fields: (i32, u32, i32),
    ) {
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.transactions.level_mut(key) {
            journal.orbs.entry(orb).or_insert(fields);
        }
    }
    fn journal_station_click(
        &mut self,
        conn: u32,
        owner: decision::MenuId,
        station: &super::lan_menu_data::GuestStation,
    ) {
        if let Some(frame) = self.transactions.last_mut() {
            frame
                .stations
                .entry((conn, owner))
                .or_insert_with(|| station.clone());
        }
    }
    /// Keep the original cell in the transaction for the level in place.
    fn journal_biome(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        pos: [i32; 3],
        old: u16,
    ) {
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.transactions.level_mut(key) {
            journal
                .biomes
                .entry((pos[0] >> 2, pos[1] >> 2, pos[2] >> 2))
                .or_insert(old);
        }
    }
    /// Mark a written chunk unsaved at commit, without issuing any notice.
    fn journal_chunk_save(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        chunk: (i32, i32),
    ) {
        let key = LevelKey::of(&lp.common.lv);
        if let Some(journal) = self.transactions.level_mut(key) {
            journal.save_chunks.insert(chunk);
        }
    }
    /// Queue a reusable interaction effect for the outermost successful commit.
    fn defer_effect(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, effect: DeferredEffect) {
        self.after_commit(lp, After::Effect(effect));
    }
    /// Collect committed implicit `setChanged` notices while the callback runs without opening
    /// a transaction. Direct calls to `BlockEntityRef::set_changed` remain immediate.
    fn collect_quick_move_notices<R>(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        dispatch: impl FnOnce(&mut Self, &mut crate::game::Turn<Self::TurnSide>) -> R,
    ) -> (R, Vec<QuickMoveNotice>) {
        let outer = self.transactions.quick_move_notices.replace(Vec::new());
        let scope = QuickMoveFinalizer::new(self, outer);
        let result = dispatch(&mut *scope.game, lp);
        let notices = scope
            .game
            .transactions
            .quick_move_notices
            .take()
            .expect("active quick-move notice scope");
        (result, notices)
    }

    /// Journal a container notice already bound to the row that received the write.
    fn after_holder_changed(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        holder: BlockEntityIdentity,
    ) {
        let [x, y, z] = holder.position;
        self.after_commit(
            lp,
            self.side_tx_container_change_effect(lp, (x, y, z), Some(holder)),
        );
    }

    /// Runs `after` at once, or at the root commit inside a transaction, in the level in place unless it names its own.
    fn after_commit(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, after: After) {
        let after = match after {
            After::Changed(pos) => self.side_tx_container_change_effect(lp, pos, None),
            after => after,
        };
        let key = LevelKey::of(&lp.common.lv);
        let common = self.common_mut();
        match common.transactions.last_mut() {
            Some(frame) => frame.queue(key, after),
            None => self.side_tx_run_after(lp, after),
        }
    }
    fn pending_menu_data(&self, key: (u32, u64, usize)) -> Option<i32> {
        self.transactions
            .iter()
            .rev()
            .find_map(|frame| frame.menu_data.get(&key).copied())
    }

    fn journal_menu_data(&mut self, key: (u32, u64, usize), value: i32) -> bool {
        let Some(frame) = self.transactions.last_mut() else {
            return false;
        };
        frame.menu_data.insert(key, value);
        true
    }
}
impl<'g, T: crate::game::SideGame<'g>> TransactionsGameExt<'g> for T {}

include!("transactions/item_entity.rs");

use crate::game::side_ops::events::EventsSideGameExt as _;

use crate::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;
