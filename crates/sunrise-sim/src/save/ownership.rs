use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

pub use sunrise_level::chunk::block_entity::Uuid;

pub type OccPath = SmallVec<[u16; 4]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegionFolder {
    Terrain,
    Entities,
    Poi,
}

/// Logical record key: one chunk record of one region folder, never the whole region file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SaveFile {
    Region {
        dimension: Box<str>,
        folder: RegionFolder,
        chunk_x: i32,
        chunk_z: i32,
    },
    Player(Uuid),
    Data(Box<str>),
}

/// The file I/O serializes on; many logical records of a region share one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PhysicalSaveFile {
    Region {
        dimension: Box<str>,
        folder: RegionFolder,
        region: [i32; 2],
    },
    Player(Uuid),
    Data(Box<str>),
}

impl SaveFile {
    pub fn physical_file(&self) -> PhysicalSaveFile {
        match self {
            Self::Region {
                dimension,
                folder,
                chunk_x,
                chunk_z,
            } => PhysicalSaveFile::Region {
                dimension: dimension.clone(),
                folder: *folder,
                region: [chunk_x >> 5, chunk_z >> 5],
            },
            Self::Player(uuid) => PhysicalSaveFile::Player(*uuid),
            Self::Data(name) => PhysicalSaveFile::Data(name.clone()),
        }
    }

    /// The region header slot of this chunk record, `None` for a whole-file record.
    pub fn region_slot(&self) -> Option<usize> {
        match self {
            Self::Region {
                chunk_x, chunk_z, ..
            } => Some(((*chunk_x & 31) + (*chunk_z & 31) * 32) as usize),
            Self::Player(_) | Self::Data(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordGen {
    pub file: SaveFile,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssignmentToken(u64);

impl AssignmentToken {
    pub const fn get(self) -> u64 {
        self.0
    }
    pub(super) const fn mint(raw: u64) -> Self {
        Self(raw)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HandoffGen(u64);

impl HandoffGen {
    pub const fn get(self) -> u64 {
        self.0
    }
    pub(super) const fn mint(raw: u64) -> Self {
        Self(raw)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OccurrenceRef {
    pub r#gen: RecordGen,
    pub path: OccPath,
    pub root_uuid: Uuid,
}

/// Raw bytes of a path exactly as logged, never a normalized form.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PreservedPath(pub PathBuf);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    /// The header slot is the owning intent target's `region_slot()`.
    Region {
        raw_entry: u32,
        timestamp: u32,
        external: Option<PreservedPath>,
    },
    File {
        path: PreservedPath,
    },
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    pub at: Location,
    pub digest: [u8; 16],
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldOccurrence {
    pub handoff: HandoffGen,
    pub assign: AssignmentToken,
    pub previous: OccurrenceRef,
    pub occurrence: OccurrenceRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub handoff: HandoffGen,
    pub assign: AssignmentToken,
    pub dest_occurrence: OccurrenceRef,
    pub subtree: [u8; 16],
}

pub type Retirement = (HandoffGen, AssignmentToken, OccurrenceRef);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishIntent {
    pub id: CommitId,
    pub target: RecordGen,
    pub old: Generation,
    pub prepared: Generation,
    pub receives: SmallVec<[Receipt; 1]>,
    pub retires: SmallVec<[Retirement; 1]>,
    pub holds: SmallVec<[HeldOccurrence; 2]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Durable(RecordGen),
    RolledBack(RecordGen),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogEntry {
    Intent(PublishIntent),
    Decided {
        id: CommitId,
        outcome: Decision,
    },
    Retired {
        id: CommitId,
    },
    HandoffOpen {
        r#gen: HandoffGen,
        assign: AssignmentToken,
        source: OccurrenceRef,
        dest: SaveFile,
        nodes: SmallVec<[Uuid; 4]>,
    },
    Retarget {
        r#gen: HandoffGen,
        assign: AssignmentToken,
        dest: SaveFile,
    },
    Cancelled {
        r#gen: HandoffGen,
        assign: AssignmentToken,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    Durable {
        file: SaveFile,
        r#gen: RecordGen,
    },
    RolledBack {
        file: SaveFile,
        kept: RecordGen,
        error: io::ErrorKind,
    },
    Uncertain {
        file: SaveFile,
        commit: CommitId,
    },
}

/// The writer thread is gone or poisoned; `join_writer` reports it (Core B6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterFailed {
    pub kind: io::ErrorKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileFenceState {
    #[default]
    Free,
    Held {
        commit: CommitId,
    },
    Uncertain {
        commit: CommitId,
    },
}

impl FileFenceState {
    pub const fn holder(self) -> Option<CommitId> {
        match self {
            Self::Free => None,
            Self::Held { commit } | Self::Uncertain { commit } => Some(commit),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    Old,
    New,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FenceRefusal {
    Held { by: CommitId },
    Uncertain { by: CommitId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntentRefusal {
    NotFenced,
    FencedByOther { by: CommitId },
    DuplicateCommit,
    DuplicateTarget,
    StaleTarget { last_decided_seq: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecideRefusal {
    UnknownCommit,
    AlreadyDecided,
    TargetMismatch,
    Superseded { last_decided_seq: u64 },
    NotPrepared,
    ConflictingDecision { latched: Decision },
}

/// A validated decision whose `Decided` entry is not yet durable; it changes no ownership, fence or cleanup state.
#[derive(Debug)]
#[must_use = "append and force `entry()`, then `forced()`; a failed force keeps the decision latched for retry"]
pub struct PreparedDecision {
    id: CommitId,
    outcome: Decision,
}

impl PreparedDecision {
    pub const fn id(&self) -> CommitId {
        self.id
    }

    pub const fn outcome(&self) -> &Decision {
        &self.outcome
    }

    /// The `Decided` entry to append and force to the ownership log.
    pub fn entry(&self) -> LogEntry {
        LogEntry::Decided {
            id: self.id,
            outcome: self.outcome.clone(),
        }
    }

    /// Call only after `entry()` is durable in the log.
    pub fn forced(self) -> ForcedDecision {
        ForcedDecision(self)
    }
}

/// A decision whose log entry is durable; the only input that advances lineage, fences and cleanup.
#[derive(Debug)]
pub struct ForcedDecision(PreparedDecision);

impl ForcedDecision {
    pub const fn id(&self) -> CommitId {
        self.0.id
    }

    pub const fn outcome(&self) -> &Decision {
        &self.0.outcome
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallRefusal {
    UnknownCommit,
    AlreadyDecided,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetireRefusal {
    UnknownCommit,
    NotDecided,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingRemap(pub OccurrenceRef);

#[derive(Debug, Default)]
struct FileEntry {
    fence: FileFenceState,
    last_decided_seq: Option<u64>,
    next_seq: u64,
}

#[derive(Debug)]
struct OpenIntent {
    intent: PublishIntent,
    decision: Option<Decision>,
    pending_decision: Option<Decision>,
}

/// Pure per-file publication state: fences, decided sequence, open intents and their pinned generations.
#[derive(Debug, Default)]
pub struct OwnershipState {
    files: BTreeMap<SaveFile, FileEntry>,
    intents: BTreeMap<CommitId, OpenIntent>,
    next_commit: u64,
}

impl OwnershipState {
    pub fn fresh_commit(&mut self) -> CommitId {
        self.next_commit += 1;
        CommitId(self.next_commit)
    }

    pub fn reserve_target(&mut self, file: &SaveFile) -> RecordGen {
        let entry = self.files.entry(file.clone()).or_default();
        let floor = entry.last_decided_seq.map_or(0, |seq| seq + 1);
        let seq = entry.next_seq.max(floor);
        entry.next_seq = seq + 1;
        RecordGen {
            file: file.clone(),
            seq,
        }
    }

    pub fn fence_state(&self, file: &SaveFile) -> FileFenceState {
        self.files
            .get(file)
            .map_or(FileFenceState::Free, |e| e.fence)
    }

    pub fn last_decided_seq(&self, file: &SaveFile) -> Option<u64> {
        self.files.get(file).and_then(|e| e.last_decided_seq)
    }

    pub fn acquire_fence(&mut self, file: &SaveFile, id: CommitId) -> Result<(), FenceRefusal> {
        let entry = self.files.entry(file.clone()).or_default();
        match entry.fence {
            FileFenceState::Free => {
                entry.fence = FileFenceState::Held { commit: id };
                Ok(())
            }
            FileFenceState::Held { commit } => Err(FenceRefusal::Held { by: commit }),
            FileFenceState::Uncertain { commit } => Err(FenceRefusal::Uncertain { by: commit }),
        }
    }

    pub fn release_fence(&mut self, file: &SaveFile, id: CommitId) {
        if let Some(entry) = self.files.get_mut(file)
            && entry.fence == (FileFenceState::Held { commit: id })
        {
            entry.fence = FileFenceState::Free;
        }
    }

    /// Registers the intent before its log append is attempted, so a failed append stays fenced.
    pub fn submit_intent(&mut self, intent: PublishIntent) -> Result<(), IntentRefusal> {
        let file = &intent.target.file;
        let entry = self.files.get(file).ok_or(IntentRefusal::NotFenced)?;
        match entry.fence.holder() {
            None => return Err(IntentRefusal::NotFenced),
            Some(by) if by != intent.id => return Err(IntentRefusal::FencedByOther { by }),
            Some(_) => {}
        }
        if self.intents.contains_key(&intent.id) {
            return Err(IntentRefusal::DuplicateCommit);
        }
        if let Some(last_decided_seq) = entry.last_decided_seq
            && intent.target.seq <= last_decided_seq
        {
            return Err(IntentRefusal::StaleTarget { last_decided_seq });
        }
        let seq = intent.target.seq;
        if self
            .intents
            .values()
            .any(|o| o.intent.target.file == *file && o.intent.target.seq == seq)
        {
            return Err(IntentRefusal::DuplicateTarget);
        }
        self.intents.insert(
            intent.id,
            OpenIntent {
                intent,
                decision: None,
                pending_decision: None,
            },
        );
        Ok(())
    }

    /// Any failure at or after the intent append: the file stays fenced until a durable `Decided`.
    pub fn mark_uncertain(&mut self, id: CommitId) -> bool {
        let Some(open) = self.intents.get(&id) else {
            return false;
        };
        if open.decision.is_some() {
            return false;
        }
        let file = open.intent.target.file.clone();
        let entry = self.files.entry(file).or_default();
        entry.fence = FileFenceState::Uncertain { commit: id };
        true
    }

    /// At open: an `Intent` without `Decided` fences its file until reconciled.
    pub fn replay_intent(&mut self, intent: PublishIntent) {
        self.next_commit = self.next_commit.max(intent.id.0);
        let entry = self.files.entry(intent.target.file.clone()).or_default();
        entry.next_seq = entry.next_seq.max(intent.target.seq + 1);
        let id = intent.id;
        self.intents.insert(
            id,
            OpenIntent {
                intent,
                decision: None,
                pending_decision: None,
            },
        );
        self.advance_fence(id);
    }

    pub fn intent(&self, id: CommitId) -> Option<&PublishIntent> {
        self.intents.get(&id).map(|o| &o.intent)
    }

    pub fn decision(&self, id: CommitId) -> Option<&Decision> {
        self.intents.get(&id).and_then(|o| o.decision.as_ref())
    }

    /// An undecided intent whose attempted decision is latched and whose obligations name `handoff`.
    pub(super) fn pending_decision_for_handoff(&self, handoff: HandoffGen) -> Option<CommitId> {
        self.intents
            .values()
            .find(|o| {
                o.decision.is_none()
                    && o.pending_decision.is_some()
                    && (o.intent.receives.iter().any(|r| r.handoff == handoff)
                        || o.intent.retires.iter().any(|r| r.0 == handoff)
                        || o.intent.holds.iter().any(|h| h.handoff == handoff))
            })
            .map(|o| o.intent.id)
    }

    /// Readers of a file with an undecided intent wait on its reconciliation.
    pub fn blocks_readers(&self, file: &SaveFile) -> bool {
        self.intents
            .values()
            .any(|o| o.decision.is_none() && o.intent.target.file == *file)
    }

    /// Undecided intents in ascending `target.seq` per `SaveFile`.
    pub fn reconcile_order(&self) -> Vec<CommitId> {
        let mut open: Vec<_> = self
            .intents
            .values()
            .filter(|o| o.decision.is_none())
            .map(|o| (&o.intent.target, o.intent.id))
            .collect();
        open.sort();
        open.into_iter().map(|(_, id)| id).collect()
    }

    /// Step 1 of reconciliation: the durable record that already supersedes this target, if any.
    pub fn supersession_fence(&self, target: &RecordGen) -> Option<RecordGen> {
        let seq = self.last_decided_seq(&target.file)?;
        (seq >= target.seq).then(|| RecordGen {
            file: target.file.clone(),
            seq,
        })
    }

    /// The generation reconciliation installs; both pinned inputs are intact until `Decided`.
    pub fn select_install(
        &self,
        id: CommitId,
        pick: Selected,
    ) -> Result<&Generation, InstallRefusal> {
        let open = self.intents.get(&id).ok_or(InstallRefusal::UnknownCommit)?;
        if open.decision.is_some() {
            return Err(InstallRefusal::AlreadyDecided);
        }
        Ok(match pick {
            Selected::Old => &open.intent.old,
            Selected::New => &open.intent.prepared,
        })
    }

    fn validate_decision(&self, id: CommitId, decision: &Decision) -> Result<(), DecideRefusal> {
        let open = self.intents.get(&id).ok_or(DecideRefusal::UnknownCommit)?;
        let target = &open.intent.target;
        match decision {
            Decision::Durable(done) => {
                if done != target {
                    return Err(DecideRefusal::TargetMismatch);
                }
                if let Some(last_decided_seq) = self.last_decided_seq(&target.file)
                    && last_decided_seq >= done.seq
                {
                    return Err(DecideRefusal::Superseded { last_decided_seq });
                }
            }
            Decision::RolledBack(kept) => {
                if kept.file != target.file {
                    return Err(DecideRefusal::TargetMismatch);
                }
            }
        }
        Ok(())
    }

    /// Latches the intent's one decision awaiting its log force; a retry of the same outcome returns the same entry and a different one is refused.
    pub fn prepare_decision(
        &mut self,
        id: CommitId,
        outcome: Decision,
    ) -> Result<PreparedDecision, DecideRefusal> {
        let open = self.intents.get(&id).ok_or(DecideRefusal::UnknownCommit)?;
        if open.decision.is_some() {
            return Err(DecideRefusal::AlreadyDecided);
        }
        match &open.pending_decision {
            Some(latched) if *latched == outcome => return Ok(PreparedDecision { id, outcome }),
            Some(latched) => {
                return Err(DecideRefusal::ConflictingDecision {
                    latched: latched.clone(),
                });
            }
            None => {}
        }
        self.validate_decision(id, &outcome)?;
        let open = self
            .intents
            .get_mut(&id)
            .ok_or(DecideRefusal::UnknownCommit)?;
        open.pending_decision = Some(outcome.clone());
        Ok(PreparedDecision { id, outcome })
    }

    /// Applies a decision already durable in the log: advances the sequence and releases the fence; an identical repeat is a no-op.
    pub(super) fn commit_decision(
        &mut self,
        id: CommitId,
        decision: Decision,
    ) -> Result<Option<PublishIntent>, DecideRefusal> {
        let open = self.intents.get(&id).ok_or(DecideRefusal::UnknownCommit)?;
        if let Some(existing) = &open.decision {
            return if *existing == decision {
                Ok(None)
            } else {
                Err(DecideRefusal::ConflictingDecision {
                    latched: existing.clone(),
                })
            };
        }
        if let Some(latched) = &open.pending_decision
            && *latched != decision
        {
            return Err(DecideRefusal::ConflictingDecision {
                latched: latched.clone(),
            });
        }
        self.validate_decision(id, &decision)?;
        let file = open.intent.target.file.clone();
        if let Decision::Durable(done) = &decision {
            let entry = self.files.entry(file).or_default();
            entry.last_decided_seq = Some(done.seq);
        }
        let open = self
            .intents
            .get_mut(&id)
            .ok_or(DecideRefusal::UnknownCommit)?;
        open.decision = Some(decision);
        open.pending_decision = None;
        let intent = open.intent.clone();
        self.advance_fence(id);
        Ok(Some(intent))
    }

    /// Commits only the decision latched on the intent.
    pub(super) fn commit_forced(
        &mut self,
        forced: ForcedDecision,
    ) -> Result<PublishIntent, DecideRefusal> {
        let PreparedDecision { id, outcome } = forced.0;
        let open = self.intents.get(&id).ok_or(DecideRefusal::UnknownCommit)?;
        if open.decision.is_some() {
            return Err(DecideRefusal::AlreadyDecided);
        }
        if open.pending_decision.as_ref() != Some(&outcome) {
            return Err(DecideRefusal::NotPrepared);
        }
        self.commit_decision(id, outcome)?
            .ok_or(DecideRefusal::AlreadyDecided)
    }

    /// Pinned `.prev`/`.next`/`.tmp`/`install` files and old sectors may go only after `Decided`.
    pub fn may_cleanup(&self, id: CommitId) -> bool {
        self.decision(id).is_some()
    }

    pub fn retire(&mut self, id: CommitId) -> Result<PublishIntent, RetireRefusal> {
        let open = self.intents.get(&id).ok_or(RetireRefusal::UnknownCommit)?;
        if open.decision.is_none() {
            return Err(RetireRefusal::NotDecided);
        }
        let removed = self
            .intents
            .remove(&id)
            .ok_or(RetireRefusal::UnknownCommit)?;
        Ok(removed.intent)
    }

    fn advance_fence(&mut self, settled: CommitId) {
        let Some(file) = self
            .intents
            .get(&settled)
            .map(|o| o.intent.target.file.clone())
        else {
            return;
        };
        let next = self
            .intents
            .values()
            .filter(|o| o.decision.is_none() && o.intent.target.file == file)
            .map(|o| (o.intent.target.seq, o.intent.id))
            .min();
        let entry = self.files.entry(file).or_default();
        if entry.fence.holder() == Some(settled) || entry.fence == FileFenceState::Free {
            entry.fence = match next {
                Some((_, commit)) => FileFenceState::Uncertain { commit },
                None => FileFenceState::Free,
            };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffPhase {
    Open,
    Received(Receipt),
    Retired,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct HandoffRecord {
    pub origin: OccurrenceRef,
    pub source: OccurrenceRef,
    pub dest: SaveFile,
    pub dest_occ: Option<OccurrenceRef>,
    pub nodes: SmallVec<[Uuid; 4]>,
    pub active: AssignmentToken,
    pub phase: HandoffPhase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineageState {
    Durable {
        handoff: HandoffGen,
    },
    Pending {
        handoff: HandoffGen,
        assign: AssignmentToken,
        dest: SaveFile,
    },
    Stale {
        handoff: HandoffGen,
    },
}

/// Handoff table and exact-occurrence lineage; `save/handoff.rs` owns the behaviour.
#[derive(Clone, Debug, Default)]
pub struct TreeState {
    pub(super) handoffs: BTreeMap<HandoffGen, HandoffRecord>,
    pub(super) lineage: BTreeMap<OccurrenceRef, LineageState>,
    pub(super) open_by_source: BTreeMap<OccurrenceRef, HandoffGen>,
    pub(super) last_handoff: u64,
    pub(super) last_assign: u64,
}

impl TreeState {
    pub fn handoff(&self, gen_: HandoffGen) -> Option<&HandoffRecord> {
        self.handoffs.get(&gen_)
    }

    /// Every handoff, oldest first.
    pub fn handoffs(&self) -> impl DoubleEndedIterator<Item = (HandoffGen, &HandoffRecord)> + '_ {
        self.handoffs
            .iter()
            .map(|(&handoff, record)| (handoff, record))
    }

    pub fn lineage_of(&self, occ: &OccurrenceRef) -> Option<&LineageState> {
        self.lineage.get(occ)
    }
}

/// Obligations a queued write carries; they follow the write that supersedes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Obligations {
    pub receives: SmallVec<[Receipt; 1]>,
    pub retires: SmallVec<[Retirement; 1]>,
    pub holds: SmallVec<[HeldOccurrence; 2]>,
}

impl Obligations {
    pub fn of(intent: &PublishIntent) -> Self {
        Self {
            receives: intent.receives.clone(),
            retires: intent.retires.clone(),
            holds: intent.holds.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.receives.is_empty() && self.retires.is_empty() && self.holds.is_empty()
    }

    pub fn install(self, intent: &mut PublishIntent) {
        intent.receives = self.receives;
        intent.retires = self.retires;
        intent.holds = self.holds;
    }

    /// Moves `self` into the superseding job, re-pointing each landed occurrence but never its durable `previous`; the superseding job's own entry per `(handoff, assign)` wins.
    pub fn forward_into(
        self,
        into: &mut Obligations,
        remap: &BTreeMap<OccurrenceRef, OccurrenceRef>,
    ) -> Result<(), MissingRemap> {
        let lookup = |occ: &OccurrenceRef| {
            remap
                .get(occ)
                .cloned()
                .ok_or_else(|| MissingRemap(occ.clone()))
        };
        let mut receives = SmallVec::<[Receipt; 1]>::new();
        for mut receipt in self.receives {
            receipt.dest_occurrence = lookup(&receipt.dest_occurrence)?;
            receives.push(receipt);
        }
        let mut holds = SmallVec::<[HeldOccurrence; 2]>::new();
        for mut held in self.holds {
            held.occurrence = lookup(&held.occurrence)?;
            holds.push(held);
        }
        for receipt in receives {
            let taken = into
                .receives
                .iter()
                .any(|r| r.handoff == receipt.handoff && r.assign == receipt.assign);
            if !taken {
                into.receives.push(receipt);
            }
        }
        for held in holds {
            let taken = into
                .holds
                .iter()
                .any(|h| h.handoff == held.handoff && h.assign == held.assign);
            if !taken {
                into.holds.push(held);
            }
        }
        for retire in self.retires {
            if !into.retires.contains(&retire) {
                into.retires.push(retire);
            }
        }
        Ok(())
    }
}

/// The only writer of the ownership log: publication state, tree state and the entries awaiting append.
#[derive(Debug, Default)]
pub struct OwnershipAuthority {
    pub(super) publications: OwnershipState,
    pub(super) trees: TreeState,
    pub(super) pending_log: Vec<LogEntry>,
}

impl OwnershipAuthority {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publications(&self) -> &OwnershipState {
        &self.publications
    }

    pub fn trees(&self) -> &TreeState {
        &self.trees
    }

    pub fn fresh_commit(&mut self) -> CommitId {
        self.publications.fresh_commit()
    }

    pub fn reserve_target(&mut self, file: &SaveFile) -> RecordGen {
        self.publications.reserve_target(file)
    }

    pub fn acquire_fence(&mut self, file: &SaveFile, id: CommitId) -> Result<(), FenceRefusal> {
        self.publications.acquire_fence(file, id)
    }

    pub fn release_fence(&mut self, file: &SaveFile, id: CommitId) {
        self.publications.release_fence(file, id);
    }

    pub fn mark_uncertain(&mut self, id: CommitId) -> bool {
        self.publications.mark_uncertain(id)
    }

    /// Step one of a decision: nothing changes until `apply_forced_decision` receives the forced entry.
    pub fn prepare_decision(
        &mut self,
        id: CommitId,
        outcome: Decision,
    ) -> Result<PreparedDecision, DecideRefusal> {
        self.publications.prepare_decision(id, outcome)
    }

    pub fn reconcile_order(&self) -> Vec<CommitId> {
        self.publications.reconcile_order()
    }

    pub fn supersession_fence(&self, target: &RecordGen) -> Option<RecordGen> {
        self.publications.supersession_fence(target)
    }

    pub fn select_install(
        &self,
        id: CommitId,
        pick: Selected,
    ) -> Result<&Generation, InstallRefusal> {
        self.publications.select_install(id, pick)
    }

    pub fn may_cleanup(&self, id: CommitId) -> bool {
        self.publications.may_cleanup(id)
    }

    pub fn blocks_readers(&self, file: &SaveFile) -> bool {
        self.publications.blocks_readers(file)
    }

    pub fn take_log(&mut self) -> Vec<LogEntry> {
        std::mem::take(&mut self.pending_log)
    }
}
