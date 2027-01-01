//! Entities a transaction adds and removes: an abort takes joined entities out, and the root commit tells joins and removes marked ones.
use super::{Frame, KeptAttachments, LevelJournals, LevelKey};
use crate::game::Dim;
use crate::game::commands_common::Target;
use mod_api::EntityRef;
use std::collections::HashMap;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_sim::store::key::EntityKey;

/// A raw record of `persist.anon` (kind and position bits) as it was: what an aborted spawn
/// puts back.
pub(in crate::game) type KeptAnon = (
    (String, [u64; 3]),
    Option<(sunrise_core::geometry::Vec3, sunrise_core::nbt::Tag)>,
);

/// Deferred entity lifecycle announcements, removals, and anon persistence restores for one level.
#[derive(Default)]
pub struct EntityJournal {
    /// The removals asked for, in order: each runs at the root commit.
    pub removals: Vec<Removal>,
    /// The join and leave announcements held for the root commit, in order.
    pub announcements: Vec<Announcement>,
    /// Each raw record a spawn wrote over in `persist.anon`, as it was before the first such spawn.
    pub anon: Vec<KeptAnon>,
    /// The ids whose add point this frame left to the tell of their held fresh join: set on that join at the root commit, gone with an abort.
    pub pairs: Vec<u32>,
}

impl EntityJournal {
    /// Whether this journal recorded no entity removals, announcements, or anon writes.
    #[inline]
    pub fn is_empty_for_commit(&self) -> bool {
        self.removals.is_empty()
            && self.announcements.is_empty()
            && self.anon.is_empty()
            && self.pairs.is_empty()
    }
}

/// A removal waiting for the root commit.
#[derive(Clone, Copy)]
pub enum Removal {
    /// The mob is marked already; a killed one's effects that act on removal wait.
    Mob {
        id: u32,
        killed: bool,
    },
    Other(EntityRef),
    /// A full Entity.kill, including its death and removal effects, not just discard.
    Kill(EntityRef),
}

/// What mods are told of entities joining and leaving, held while a transaction is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Announcement {
    /// `native_joins_flush` of the entities joined with ids through `through`, as the caller said whether they came with a chunk.
    Joins {
        loaded_from_disk: bool,
        through: u32,
    },
    /// `addFreshEntity` for one row, independent of unrelated joins held by `item_toss`; with `pair`, its add point waits for this tell and the row is tracked only if the join keeps it.
    FreshJoin { key: EntityKey, id: u32, pair: bool },
    /// `native_entity_left`.
    Left(u32),
    /// `native_leaves_flush`.
    Leaves,
}

impl Announcement {
    pub fn is_join(self) -> bool {
        matches!(self, Self::Joins { .. } | Self::FreshJoin { .. })
    }
}

/// One place in a commit's queue.
pub enum Step {
    Tell(Announcement),
    /// The removals of a transaction, run once its joins are told.
    Remove(Vec<Removal>),
}

impl Step {
    /// A journal's steps: its joins, then its removals, then the rest of what it held.
    pub fn of(announcements: Vec<Announcement>, removals: Vec<Removal>) -> Vec<Step> {
        let (joins, rest): (Vec<_>, Vec<_>) =
            (announcements.into_iter()).partition(|announcement| announcement.is_join());
        let steps = joins.into_iter().map(Step::Tell);
        let steps = steps.chain([Step::Remove(removals)]);
        steps.chain(rest.into_iter().map(Step::Tell)).collect()
    }
}

/// Sets `pair` on the held fresh joins of `ids` in `queue`, the add points a committed frame left to their tells.
pub fn mark_pairs(queue: &mut [Step], ids: &[u32]) {
    for step in queue {
        if let Step::Tell(Announcement::FreshJoin { id, pair, .. }) = step
            && ids.contains(id)
        {
            *pair = true;
        }
    }
}

/// Where one level's share of a root commit is in being told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TellState {
    /// Journaled and sealed, but not yet told: appended work is told when its turn comes.
    Pending,
    /// Being told: appended work is told by the same loop.
    Telling,
    /// Told to the end: it takes no more work.
    Sealed,
}

/// A root commit telling one level's joins and leaves; what its listeners ask for meanwhile queues behind it.
pub struct Committing {
    pub level: LevelKey,
    pub state: TellState,
    /// The entities the transaction added and removed: never told to join.
    pub removed: Vec<u32>,
    /// What is left to tell, in the order it was asked for: the transaction's own
    /// announcements, then those the listeners ask for. Entries stay, so an index is a place.
    pub queue: Vec<Step>,
    /// The entity whose removal is running: it reads as present until it has run, as it does
    /// outside a transaction.
    pub removing: Option<u32>,
}

/// The innermost commit of `level` that still takes work, past a listener's commit in another level above it.
pub fn committing_in(commits: &mut [Committing], level: LevelKey) -> Option<&mut Committing> {
    commits
        .iter_mut()
        .rev()
        .find(|commit| commit.level == level && commit.state != TellState::Sealed)
}

impl EntityJournal {
    /// Merges a committed child frame's deferred lifecycle records into the enclosing frame.
    pub fn merge(&mut self, child: Self) {
        self.removals.extend(child.removals);
        self.pairs.extend(child.pairs);
        for kept in child.anon {
            self.keep_anon(kept);
        }
        for announcement in child.announcements {
            self.announce(announcement);
        }
    }
    /// Keeps the first record each key had: a later spawn there wrote over this one's.
    fn keep_anon(&mut self, kept: KeptAnon) {
        if !self.anon.iter().any(|(key, _)| *key == kept.0) {
            self.anon.push(kept);
        }
    }
    fn announce(&mut self, announcement: Announcement) {
        match (self.announcements.last_mut(), announcement) {
            // One flush covers both when they were told alike.
            (
                Some(Announcement::Joins {
                    loaded_from_disk: held,
                    through: held_through,
                }),
                Announcement::Joins {
                    loaded_from_disk,
                    through,
                },
            ) if *held == loaded_from_disk => *held_through = (*held_through).max(through),
            (Some(last), announcement) if *last == announcement => {}
            _ => self.announcements.push(announcement),
        }
    }
}

impl crate::game::CommonGame<'_> {
    /// Holds `announcement` for the open transaction or the commit being told in this level: true when it waits.
    pub fn hold_announcement(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        announcement: Announcement,
    ) -> bool {
        let key = LevelKey::of(&lp.lv);
        if let Some(journal) = self.transactions.level_mut(key) {
            journal.lifetimes.announce(announcement);
            return true;
        }
        match committing_in(&mut self.transactions.committing, key) {
            Some(commit) => {
                commit.queue.push(Step::Tell(announcement));
                true
            }
            None => false,
        }
    }
    /// The entity id the joins held in the level in place reach: those entities were constructed when they were held.
    pub fn held_joins_through(&self, lp: &crate::game::CommonTurn) -> u32 {
        let key = LevelKey::of(&lp.lv);
        let held = |announcement: &Announcement| match announcement {
            Announcement::Joins { through, .. } => Some(*through),
            _ => None,
        };
        let open = (self.transactions.iter())
            .filter_map(|frame| frame.levels.get(key))
            .flat_map(|journal| journal.lifetimes.announcements.iter().filter_map(held));
        let told = (self.transactions.committing.iter())
            .filter(|commit| commit.level == key)
            .flat_map(|commit| commit.queue.iter())
            .filter_map(|step| match step {
                Step::Tell(announcement) => held(announcement),
                Step::Remove(_) => None,
            });
        open.chain(told).max().unwrap_or_default()
    }
    /// Defers the add point of `id` to the tell of its still-held fresh join: the request stays in the innermost open frame until the root commit sets `pair` ([`mark_pairs`]), or, with only a commit being told, sets it now; false when no fresh join of `id` is held in this level.
    pub fn pair_when_told(&mut self, lp: &crate::game::CommonTurn, id: u32) -> bool {
        if !self.fresh_join_held(lp, id) {
            return false;
        }
        let key = LevelKey::of(&lp.lv);
        match self.transactions.level_mut(key) {
            Some(journal) => journal.lifetimes.pairs.push(id),
            None => {
                for commit in (self.transactions.committing.iter_mut())
                    .filter(|commit| commit.level == key && commit.state != TellState::Sealed)
                {
                    mark_pairs(&mut commit.queue, &[id]);
                }
            }
        }
        true
    }
    /// Whether a fresh join of `id` is held in this level, to be told later.
    pub fn fresh_join_held(&self, lp: &crate::game::CommonTurn, id: u32) -> bool {
        let key = LevelKey::of(&lp.lv);
        let names = |announcement: &Announcement| matches!(announcement, Announcement::FreshJoin { id: held, .. } if *held == id);
        let open = (self.transactions.iter())
            .filter_map(|frame| frame.levels.get(key))
            .any(|journal| journal.lifetimes.announcements.iter().any(names));
        open || (self.transactions.committing.iter())
            .filter(|commit| commit.level == key && commit.state != TellState::Sealed)
            .flat_map(|commit| commit.queue.iter())
            .any(|step| matches!(step, Step::Tell(announcement) if names(announcement)))
    }
    /// A spawn wrote over `was` in `persist.anon` under `key`: an abort puts it back.
    pub fn journal_anon(&mut self, lp: &mut crate::game::CommonTurn, kept: KeptAnon) {
        let key = LevelKey::of(&lp.lv);
        if let Some(journal) = self.transactions.level_mut(key) {
            journal.lifetimes.keep_anon(kept);
        }
    }
    /// `entity_remove` of `target` inside a transaction or a commit being told: marked now, removed later; false when neither is open.
    pub fn journal_removal(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        entity: EntityRef,
        target: Target,
        killed: bool,
    ) -> bool {
        if let Target::Mob(id) = target {
            return self.journal_mob_removal(lp, id, killed);
        }
        let key = LevelKey::of(&lp.lv);
        let Some(journal) = self.transactions.level_mut(key) else {
            return self.queue_commit_removal(lp, entity.id().get(), Removal::Other(entity));
        };
        journal.lifetimes.removals.push(Removal::Other(entity));
        true
    }
    /// A mob's removal asked inside an open frame or behind a telling commit of this level: queued for the root commit; false when neither holds it.
    pub fn journal_mob_removal(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        id: u32,
        killed: bool,
    ) -> bool {
        let key = LevelKey::of(&lp.lv);
        let Some(journal) = self.transactions.level_mut(key) else {
            return self.queue_commit_removal(lp, id, Removal::Mob { id, killed });
        };
        let already = crate::game::commands_common::entity_key_of(&lp.lv.store, id)
            .and_then(|key| lp.lv.store.base(key))
            .is_some_and(|base| base.is_removed())
            || journal
                .lifetimes
                .removals
                .iter()
                .any(|r| matches!(r, Removal::Mob { id: r_id, .. } if *r_id == id));
        if !already {
            journal.lifetimes.removals.push(Removal::Mob { id, killed });
        }
        true
    }
    /// A removal asked while no frame is open but a commit of this level still takes work: it waits behind what is being told.
    fn queue_commit_removal(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        id: u32,
        removal: Removal,
    ) -> bool {
        let Some(commit) = committing_in(&mut self.transactions.committing, LevelKey::of(&lp.lv))
        else {
            return false;
        };
        commit.removed.push(id);
        commit.queue.push(Step::Remove(vec![removal]));
        true
    }
    /// Mark an admitted kill in `dimension` invisible now, leaving its effects to the root commit or the commit being told there.
    pub fn journal_kill(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        dimension: mod_api::DimensionKey,
        entity: EntityRef,
    ) -> bool {
        let key = LevelKey::of(&lp.lv);
        if key.dim.key() == dimension
            && let Some(journal) = self.transactions.level_mut(key)
        {
            journal.lifetimes.removals.push(Removal::Kill(entity));
            return true;
        }
        let Some(commit) = (self.transactions.committing.iter_mut().rev()).find(|commit| {
            commit.level.dim.key() == dimension && commit.state != TellState::Sealed
        }) else {
            return false;
        };
        commit.removed.push(entity.id().get());
        commit.queue.push(Step::Remove(vec![Removal::Kill(entity)]));
        true
    }

    /// Whether a commit of `dimension` still takes work, so a kill asked now waits behind its tell.
    pub fn is_telling(&self, dimension: mod_api::DimensionKey) -> bool {
        (self.transactions.committing.iter())
            .any(|commit| commit.level.dim.key() == dimension && commit.state != TellState::Sealed)
    }
}

pub trait EntityRemovalGameExt<'g>: crate::game::SideGame<'g> {
    /// Whether a mod or an open transaction removed `target` in the active level.
    fn target_removed(&self, lp: &crate::game::Turn<Self::TurnSide>, target: &Target) -> bool {
        !crate::game::resident_memory::is_target_visible(
            &lp.common.lv.store,
            &lp.common.lv.persist,
            target,
        ) || self.removal_pending(lp, target)
    }

    /// Whether an open transaction removes `target`, which reads as gone until it closes.
    fn removal_pending(&self, lp: &crate::game::Turn<Self::TurnSide>, target: &Target) -> bool {
        self.removal_pending_in(lp, lp.common.lv.dim(), target)
    }

    /// Transactions keep pending removals when their level is parked.
    fn removal_pending_in(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        dimension: Dim,
        target: &Target,
    ) -> bool {
        let Some(id) =
            <Self::State as crate::game::side_ops::world::SideOps>::side_resident_target_id(
                lp, self, *target,
            )
        else {
            return false;
        };
        let open = self.transactions.iter().any(|frame| {
            frame.levels.iter().any(|journal| {
                journal.key.dim == dimension && (journal.lifetimes.removals.iter()).any(|removal| {
                    matches!(removal, Removal::Other(e) | Removal::Kill(e) if e.id().get() == id)
                        || matches!(removal, Removal::Mob { id: r_id, .. } if *r_id == id)
                })
            })
        });
        // A commit's removals wait for its joins to be told: its entities read as gone until then.
        open || (self.transactions.committing.iter()).any(|commit| {
            commit.level.dim == dimension
                && commit.removed.contains(&id)
                && commit.removing != Some(id)
        })
    }
}

impl<'g, G: crate::game::SideGame<'g>> EntityRemovalGameExt<'g> for G {}

/// Where an abort leaves the way back for a map whose entity was taken for a transfer and has
/// not arrived yet: its arrival puts these contents in place of the map it carries. It lives
/// with the transfer's own state, so it goes with it if the arrival never comes.
pub type ArrivalRollback =
    std::sync::Arc<std::sync::Mutex<Option<sunrise_mod_runtime::attachments::Attachments>>>;

/// The index registration of an entity that left this level inside a transaction, with its
/// lifetime slot: both retire when the root closes, committed or not, since travel is not
/// undone. Until then the source level's index keeps the rows it had at the take.
pub struct Departure {
    pub lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub registration: Option<sunrise_mod_runtime::attachments::AttachmentRegistration>,
}

impl Drop for Departure {
    fn drop(&mut self) {
        self.lifetime.retire();
        if let Some(registration) = &self.registration {
            registration.unregister();
        }
    }
}

fn remove_entity_attachment(levels: &mut LevelJournals, id: u32) -> Option<KeptAttachments> {
    levels
        .iter_mut()
        .find_map(|journal| journal.attachments.remove(&Holder::Entity(id)))
}

impl crate::game::CommonGame<'_> {
    /// Entity `id` is taken for a transfer inside a transaction, its map kept under `id`: the
    /// slot its arrival reads an abort's way back from, if the abort comes first.
    pub fn journal_in_flight(&mut self, id: u32) -> ArrivalRollback {
        let slot = ArrivalRollback::default();
        if let Some(frame) = self.transactions.last_mut() {
            frame.in_flight.insert(id, slot.clone());
        }
        slot
    }
    /// An abort of `frame` before its in-flight entities arrived: each kept map goes to its arrival's slot, and the enclosing frame takes the slots on.
    pub fn roll_back_in_flight(&mut self, frame: &mut Frame) {
        for (id, slot) in std::mem::take(&mut frame.in_flight) {
            // 🤖 Agent: as in `journal_travel`, both are consumed and the travelled one, kept
            // before the entity arrived under `id`, is the older and the one put back.
            let travelled = frame.travelled.remove(&id);
            let kept = remove_entity_attachment(&mut frame.levels, id);
            if let Some(kept) = travelled.or(kept) {
                *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(kept.contents);
            }
            if let Some(outer) = self.transactions.last_mut() {
                outer.in_flight.entry(id).or_insert(slot);
            }
        }
    }
    /// The map kept under `source` went with its entity, which arrived as `arrived` in `level`: an abort puts it back there.
    pub fn journal_travel(&mut self, source: u32, arrived: u32, level: LevelKey) {
        for frame in self.transactions.iter_mut() {
            frame.in_flight.remove(&source);
            // 🤖 Agent: both are consumed, so nothing stays behind under `source`. A map that
            // travelled to `source` was kept before anything kept it under `source`, so its
            // travelled entry is the older one, and the one an abort restores.
            let travelled = frame.travelled.remove(&source);
            let kept = remove_entity_attachment(&mut frame.levels, source);
            if let Some(kept) = travelled.or(kept) {
                frame.travelled.entry(arrived).or_insert(kept);
            }
            frame
                .travelled_ids
                .entry(source)
                .or_insert((level, arrived));
        }
    }
    /// An abort's way back for the maps that travelled: their contents as the transaction first
    /// reached them, wherever their entity is now.
    pub fn restore_travelled(&mut self, travelled: HashMap<u32, KeptAttachments>) {
        for (id, kept) in travelled {
            if let Some(map) = self.entity_attachments.get_mut(&id) {
                map.replace_contents(kept.contents);
            }
        }
    }
    /// A closed transaction's departures go to the one around it, or retire at the root.
    pub fn close_departures(&mut self, departed: Vec<Departure>) {
        if let Some(outer) = self.transactions.last_mut() {
            outer.departed.extend(departed);
        }
    }
}
