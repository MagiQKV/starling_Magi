use super::ownership::{
    AssignmentToken, CommitId, DecideRefusal, Decision, ForcedDecision, HandoffGen, HandoffPhase,
    HandoffRecord, HeldOccurrence, IntentRefusal, LineageState, LogEntry, MissingRemap,
    Obligations, OccPath, OccurrenceRef, OwnershipAuthority, OwnershipState, PublishIntent,
    Receipt, RecordGen, RetireRefusal, Retirement, SaveFile, TreeState, Uuid,
};
use smallvec::SmallVec;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OccurrenceOwner {
    Durable,
    Pending {
        handoff: HandoffGen,
        assign: AssignmentToken,
        dest: SaveFile,
    },
    Stale,
    Unmanaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffTransition {
    Opened,
    Retargeted,
    CancelledToSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetargetRefusal {
    UnknownHandoff,
    NotOpen,
    PendingDecision { commit: CommitId },
    StaleSource { durable: u64 },
    SourceNotDurable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiptRefusal {
    UnknownHandoff,
    NotOpen,
    StaleAssignment { active: AssignmentToken },
    WrongDestination,
    DestinationClaimed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetirementRefusal {
    UnknownHandoff,
    NoReceipt,
    StaleAssignment { receipted: AssignmentToken },
    SourceMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldRefusal {
    UnknownHandoff,
    StaleAssignment { active: AssignmentToken },
    WrongFile,
    Closed,
    SourceMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObligationRefusal {
    Receipt(Box<Receipt>, ReceiptRefusal),
    Retire(Box<Retirement>, RetirementRefusal),
    Hold(Box<HeldOccurrence>, HoldRefusal),
    TargetMismatch,
    /// The overwritten generation holds this durable tree copy and the successor carries no hold edge for it.
    Unaccounted(Box<OccurrenceRef>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitRefusal {
    Publication(IntentRefusal),
    Obligation(ObligationRefusal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardRefusal {
    UnknownHandoff(HandoffGen),
    MissingRemap(OccurrenceRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    Decide(DecideRefusal),
    Retire(RetireRefusal),
    TreeEntry,
}

/// What a durable decision did to the lineage; refusals leave the decision standing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecidedEffects {
    pub received: Vec<Receipt>,
    pub rejected_receipts: Vec<(Receipt, ReceiptRefusal)>,
    pub retired: Vec<Retirement>,
    pub discarded_retires: Vec<(Retirement, RetirementRefusal)>,
    pub held: Vec<HeldOccurrence>,
    pub ignored_holds: Vec<(HeldOccurrence, HoldRefusal)>,
}

fn check_receipt(trees: &TreeState, receipt: &Receipt) -> Result<(), ReceiptRefusal> {
    let record = trees
        .handoffs
        .get(&receipt.handoff)
        .ok_or(ReceiptRefusal::UnknownHandoff)?;
    if record.phase != HandoffPhase::Open {
        return Err(ReceiptRefusal::NotOpen);
    }
    if receipt.assign != record.active {
        return Err(ReceiptRefusal::StaleAssignment {
            active: record.active,
        });
    }
    if receipt.dest_occurrence.r#gen.file != record.dest {
        return Err(ReceiptRefusal::WrongDestination);
    }
    match trees.lineage.get(&receipt.dest_occurrence) {
        None => Ok(()),
        Some(LineageState::Pending {
            handoff, assign, ..
        }) if *handoff == receipt.handoff && *assign == receipt.assign => Ok(()),
        Some(_) => Err(ReceiptRefusal::DestinationClaimed),
    }
}

fn check_retire(
    trees: &TreeState,
    handoff: HandoffGen,
    assign: AssignmentToken,
    superseded: &OccurrenceRef,
) -> Result<(), RetirementRefusal> {
    let record = trees
        .handoffs
        .get(&handoff)
        .ok_or(RetirementRefusal::UnknownHandoff)?;
    let HandoffPhase::Received(receipt) = &record.phase else {
        return Err(RetirementRefusal::NoReceipt);
    };
    if receipt.assign != assign {
        return Err(RetirementRefusal::StaleAssignment {
            receipted: receipt.assign,
        });
    }
    if record.source != *superseded {
        return Err(RetirementRefusal::SourceMismatch);
    }
    Ok(())
}

fn check_hold(trees: &TreeState, held: &HeldOccurrence) -> Result<(), HoldRefusal> {
    let record = trees
        .handoffs
        .get(&held.handoff)
        .ok_or(HoldRefusal::UnknownHandoff)?;
    let file = &held.occurrence.r#gen.file;
    if *file == record.source.r#gen.file {
        if !matches!(record.phase, HandoffPhase::Open | HandoffPhase::Cancelled) {
            return Err(HoldRefusal::Closed);
        }
        return if held.previous == record.source {
            Ok(())
        } else {
            Err(HoldRefusal::SourceMismatch)
        };
    }
    if *file != record.dest {
        return Err(HoldRefusal::WrongFile);
    }
    match &record.phase {
        HandoffPhase::Cancelled => Err(HoldRefusal::Closed),
        HandoffPhase::Open => {
            if held.assign != record.active {
                return Err(HoldRefusal::StaleAssignment {
                    active: record.active,
                });
            }
            match &record.dest_occ {
                Some(current) if held.previous != *current => Err(HoldRefusal::SourceMismatch),
                _ => Ok(()),
            }
        }
        HandoffPhase::Received(_) | HandoffPhase::Retired => {
            if record.dest_occ.as_ref() == Some(&held.previous) {
                Ok(())
            } else {
                Err(HoldRefusal::SourceMismatch)
            }
        }
    }
}

fn check_obligations(trees: &TreeState, intent: &PublishIntent) -> Result<(), ObligationRefusal> {
    for receipt in &intent.receives {
        if receipt.dest_occurrence.r#gen != intent.target {
            return Err(ObligationRefusal::TargetMismatch);
        }
        check_receipt(trees, receipt)
            .map_err(|why| ObligationRefusal::Receipt(Box::new(receipt.clone()), why))?;
    }
    for retire in &intent.retires {
        check_retire(trees, retire.0, retire.1, &retire.2)
            .map_err(|why| ObligationRefusal::Retire(Box::new(retire.clone()), why))?;
    }
    for held in &intent.holds {
        if held.occurrence.r#gen != intent.target {
            return Err(ObligationRefusal::TargetMismatch);
        }
        check_hold(trees, held)
            .map_err(|why| ObligationRefusal::Hold(Box::new(held.clone()), why))?;
    }
    Ok(())
}

/// Authorizes a successor against the lineage of the generation it overwrites: every durable tree copy there is carried by a hold, or the overwrite waits for a replan.
fn check_lineage(
    trees: &TreeState,
    current: Option<u64>,
    intent: &PublishIntent,
) -> Result<(), ObligationRefusal> {
    let Some(seq) = current else {
        return Ok(());
    };
    let overwritten = RecordGen {
        file: intent.target.file.clone(),
        seq,
    };
    let from = OccurrenceRef {
        r#gen: overwritten.clone(),
        path: OccPath::new(),
        root_uuid: [i32::MIN; 4],
    };
    for (occ, state) in trees.lineage.range(from..) {
        if occ.r#gen != overwritten {
            break;
        }
        let carried = intent.holds.iter().any(|held| held.previous == *occ);
        if matches!(state, LineageState::Durable { .. }) && !carried {
            return Err(ObligationRefusal::Unaccounted(Box::new(occ.clone())));
        }
    }
    Ok(())
}

/// Settles a tree copy whose handoff no longer moves it: Unmanaged in a chunk record, Durable in a player file.
fn settle_copy(
    lineage: &mut BTreeMap<OccurrenceRef, LineageState>,
    occ: OccurrenceRef,
    handoff: HandoffGen,
) {
    if matches!(occ.r#gen.file, SaveFile::Region { .. }) {
        lineage.remove(&occ);
    } else {
        lineage.insert(occ, LineageState::Durable { handoff });
    }
}

fn occurrence_owner(trees: &TreeState, occ: &OccurrenceRef) -> OccurrenceOwner {
    match trees.lineage.get(occ) {
        None => OccurrenceOwner::Unmanaged,
        Some(LineageState::Durable { .. }) => OccurrenceOwner::Durable,
        Some(LineageState::Stale { .. }) => OccurrenceOwner::Stale,
        Some(LineageState::Pending {
            handoff,
            assign,
            dest,
        }) => {
            let active = trees
                .handoffs
                .get(handoff)
                .is_some_and(|r| r.phase == HandoffPhase::Open && r.active == *assign);
            if active {
                OccurrenceOwner::Pending {
                    handoff: *handoff,
                    assign: *assign,
                    dest: dest.clone(),
                }
            } else {
                OccurrenceOwner::Stale
            }
        }
    }
}

/// A tree operation validated against the table it changes, which stays untouched: applying `entry` to that table is the operation.
pub struct PlannedTreeOp {
    pub entry: LogEntry,
    pub handoff: HandoffGen,
    pub assign: AssignmentToken,
    pub transition: HandoffTransition,
}

/// The table half of `HandoffTracker::retarget`: refusals and the entry, minting the next token.
fn plan_tracker_retarget(
    trees: &TreeState,
    handoff: HandoffGen,
    to: SaveFile,
) -> Result<PlannedTreeOp, RetargetRefusal> {
    let record = trees
        .handoffs
        .get(&handoff)
        .ok_or(RetargetRefusal::UnknownHandoff)?;
    if record.phase != HandoffPhase::Open {
        return Err(RetargetRefusal::NotOpen);
    }
    let assign = AssignmentToken::mint(trees.last_assign + 1);
    let (entry, transition) = if to == record.origin.r#gen.file {
        (
            LogEntry::Cancelled {
                r#gen: handoff,
                assign,
            },
            HandoffTransition::CancelledToSource,
        )
    } else {
        (
            LogEntry::Retarget {
                r#gen: handoff,
                assign,
                dest: to,
            },
            HandoffTransition::Retargeted,
        )
    };
    Ok(PlannedTreeOp {
        entry,
        handoff,
        assign,
        transition,
    })
}

/// The table half of `HandoffTracker::begin_with_transition`: composes with the open handoff of `source`, else opens the next one.
fn plan_tracker_begin(
    trees: &TreeState,
    source: OccurrenceRef,
    nodes: SmallVec<[Uuid; 4]>,
    to: SaveFile,
) -> Result<PlannedTreeOp, RetargetRefusal> {
    if let Some(open) = trees.open_by_source.get(&source).copied() {
        return plan_tracker_retarget(trees, open, to);
    }
    if !matches!(
        occurrence_owner(trees, &source),
        OccurrenceOwner::Unmanaged | OccurrenceOwner::Durable
    ) {
        return Err(RetargetRefusal::SourceNotDurable);
    }
    let handoff = HandoffGen::mint(trees.last_handoff + 1);
    let assign = AssignmentToken::mint(trees.last_assign + 1);
    Ok(PlannedTreeOp {
        entry: LogEntry::HandoffOpen {
            r#gen: handoff,
            assign,
            source,
            dest: to,
            nodes,
        },
        handoff,
        assign,
        transition: HandoffTransition::Opened,
    })
}

/// `OwnershipAuthority::begin_with_transition` against `trees`, changing nothing: refused while a decision of the source's handoff awaits its log force; a new handoff also needs the source record settled and still durable.
pub(super) fn plan_begin(
    publications: &OwnershipState,
    trees: &TreeState,
    source: OccurrenceRef,
    nodes: SmallVec<[Uuid; 4]>,
    to: SaveFile,
) -> Result<PlannedTreeOp, RetargetRefusal> {
    let open = trees.open_by_source.get(&source).copied();
    let lineage = trees.lineage.get(&source).map(|state| match state {
        LineageState::Durable { handoff }
        | LineageState::Pending { handoff, .. }
        | LineageState::Stale { handoff } => *handoff,
    });
    for handoff in open.into_iter().chain(lineage) {
        if let Some(commit) = publications.pending_decision_for_handoff(handoff) {
            return Err(RetargetRefusal::PendingDecision { commit });
        }
    }
    if open.is_none() {
        check_source_settled(publications, trees, &source)?;
    }
    plan_tracker_begin(trees, source, nodes, to)
}

/// `OwnershipAuthority::retarget` against `trees`, changing nothing: refused while an attempted decision of `handoff` awaits its log force.
pub(super) fn plan_retarget(
    publications: &OwnershipState,
    trees: &TreeState,
    handoff: HandoffGen,
    to: SaveFile,
) -> Result<PlannedTreeOp, RetargetRefusal> {
    if let Some(commit) = publications.pending_decision_for_handoff(handoff) {
        return Err(RetargetRefusal::PendingDecision { commit });
    }
    plan_tracker_retarget(trees, handoff, to)
}

/// The logical-record fence of a new handoff: no rewrite of the source record is in flight, and the reference is its current durable generation.
fn check_source_settled(
    publications: &OwnershipState,
    trees: &TreeState,
    source: &OccurrenceRef,
) -> Result<(), RetargetRefusal> {
    let file = &source.r#gen.file;
    let in_flight = publications.fence_state(file).holder().or_else(|| {
        publications.reconcile_order().into_iter().find(|id| {
            publications
                .intent(*id)
                .is_some_and(|intent| intent.target.file == *file)
        })
    });
    if let Some(commit) = in_flight {
        return Err(RetargetRefusal::PendingDecision { commit });
    }
    match publications.last_decided_seq(file) {
        Some(durable) if durable != source.r#gen.seq => {
            return Err(RetargetRefusal::StaleSource { durable });
        }
        _ => {}
    }
    if !matches!(
        occurrence_owner(trees, source),
        OccurrenceOwner::Unmanaged | OccurrenceOwner::Durable
    ) {
        return Err(RetargetRefusal::SourceNotDurable);
    }
    Ok(())
}

/// Tree-ownership behaviour over the handoff table; every lookup is by exact `OccurrenceRef`.
pub struct HandoffTracker<'a> {
    trees: &'a mut TreeState,
    log: &'a mut Vec<LogEntry>,
}

impl<'a> HandoffTracker<'a> {
    pub fn new(trees: &'a mut TreeState, log: &'a mut Vec<LogEntry>) -> Self {
        Self { trees, log }
    }

    /// Applies a planned entry and queues it for the log: the one way a live tree operation changes the table.
    fn commit(&mut self, entry: LogEntry) {
        self.apply(&entry);
        self.log.push(entry);
    }

    fn stale_pending(&mut self, handoff: HandoffGen) {
        for state in self.trees.lineage.values_mut() {
            if matches!(state, LineageState::Pending { handoff: h, .. } if *h == handoff) {
                *state = LineageState::Stale { handoff };
            }
        }
    }

    /// Replays or applies one tree entry; returns whether it changed the table.
    pub fn apply(&mut self, entry: &LogEntry) -> bool {
        match entry {
            LogEntry::HandoffOpen {
                r#gen,
                assign,
                source,
                dest,
                nodes,
            } => {
                self.trees.last_handoff = self.trees.last_handoff.max(r#gen.get());
                self.trees.last_assign = self.trees.last_assign.max(assign.get());
                self.trees.handoffs.insert(
                    *r#gen,
                    HandoffRecord {
                        origin: source.clone(),
                        source: source.clone(),
                        dest: dest.clone(),
                        dest_occ: None,
                        nodes: nodes.clone(),
                        active: *assign,
                        phase: HandoffPhase::Open,
                    },
                );
                self.trees
                    .lineage
                    .insert(source.clone(), LineageState::Durable { handoff: *r#gen });
                self.trees.open_by_source.insert(source.clone(), *r#gen);
                true
            }
            LogEntry::Retarget {
                r#gen,
                assign,
                dest,
            } => {
                self.trees.last_assign = self.trees.last_assign.max(assign.get());
                let open = self
                    .trees
                    .handoffs
                    .get(r#gen)
                    .is_some_and(|r| r.phase == HandoffPhase::Open);
                if !open {
                    return false;
                }
                self.stale_pending(*r#gen);
                if let Some(record) = self.trees.handoffs.get_mut(r#gen) {
                    record.active = *assign;
                    record.dest = dest.clone();
                    record.dest_occ = None;
                }
                true
            }
            LogEntry::Cancelled { r#gen, assign } => {
                self.trees.last_assign = self.trees.last_assign.max(assign.get());
                let open = self
                    .trees
                    .handoffs
                    .get(r#gen)
                    .is_some_and(|r| r.phase == HandoffPhase::Open);
                if !open {
                    return false;
                }
                self.stale_pending(*r#gen);
                if let Some(record) = self.trees.handoffs.get_mut(r#gen) {
                    record.active = *assign;
                    record.dest_occ = None;
                    record.phase = HandoffPhase::Cancelled;
                    self.trees.open_by_source.remove(&record.source);
                    settle_copy(&mut self.trees.lineage, record.source.clone(), *r#gen);
                }
                true
            }
            LogEntry::Intent(_) | LogEntry::Decided { .. } | LogEntry::Retired { .. } => false,
        }
    }

    pub fn begin_with_transition(
        &mut self,
        source: OccurrenceRef,
        nodes: SmallVec<[Uuid; 4]>,
        to: SaveFile,
    ) -> Result<(HandoffGen, AssignmentToken, HandoffTransition), RetargetRefusal> {
        let planned = plan_tracker_begin(self.trees, source, nodes, to)?;
        self.commit(planned.entry);
        Ok((planned.handoff, planned.assign, planned.transition))
    }

    /// Every retarget mints a fresh token; a return to the original source collapses to `Cancelled` with a closing token.
    pub fn retarget(
        &mut self,
        handoff: HandoffGen,
        to: SaveFile,
    ) -> Result<(AssignmentToken, HandoffTransition), RetargetRefusal> {
        let planned = plan_tracker_retarget(self.trees, handoff, to)?;
        self.commit(planned.entry);
        Ok((planned.assign, planned.transition))
    }

    /// Accepts a destination receipt only for the handoff's current active assignment.
    pub fn record_receipt(&mut self, receipt: Receipt) -> Result<(), ReceiptRefusal> {
        check_receipt(self.trees, &receipt)?;
        let handoff = receipt.handoff;
        self.stale_pending(handoff);
        let Some(record) = self.trees.handoffs.get_mut(&handoff) else {
            return Err(ReceiptRefusal::UnknownHandoff);
        };
        self.trees
            .lineage
            .insert(record.source.clone(), LineageState::Stale { handoff });
        self.trees.open_by_source.remove(&record.source);
        record.dest_occ = Some(receipt.dest_occurrence.clone());
        settle_copy(
            &mut self.trees.lineage,
            receipt.dest_occurrence.clone(),
            handoff,
        );
        record.phase = HandoffPhase::Received(receipt);
        Ok(())
    }

    /// A retirement is accepted only with its durable receipt and the handoff's current source occurrence.
    pub fn try_retire(
        &mut self,
        handoff: HandoffGen,
        assign: AssignmentToken,
        superseded: &OccurrenceRef,
    ) -> Result<(), RetirementRefusal> {
        check_retire(self.trees, handoff, assign, superseded)?;
        if let Some(record) = self.trees.handoffs.get_mut(&handoff) {
            record.phase = HandoffPhase::Retired;
        }
        Ok(())
    }

    /// Advances the lineage chain along a verified `HeldOccurrence` edge.
    pub fn record_hold(&mut self, held: &HeldOccurrence) -> Result<(), HoldRefusal> {
        check_hold(self.trees, held)?;
        let handoff = held.handoff;
        let Some(record) = self.trees.handoffs.get_mut(&handoff) else {
            return Err(HoldRefusal::UnknownHandoff);
        };
        let new = held.occurrence.clone();
        if held.occurrence.r#gen.file == record.source.r#gen.file {
            let old = std::mem::replace(&mut record.source, new.clone());
            if old != new {
                self.trees
                    .lineage
                    .insert(old.clone(), LineageState::Stale { handoff });
            }
            if record.phase == HandoffPhase::Cancelled {
                settle_copy(&mut self.trees.lineage, new.clone(), handoff);
            } else {
                self.trees
                    .lineage
                    .insert(new.clone(), LineageState::Durable { handoff });
            }
            if record.phase == HandoffPhase::Open && old != new {
                self.trees.open_by_source.remove(&old);
                self.trees.open_by_source.insert(new, handoff);
            }
            return Ok(());
        }
        let old = record.dest_occ.replace(new.clone());
        if let Some(old) = old
            && old != new
        {
            self.trees
                .lineage
                .insert(old, LineageState::Stale { handoff });
        }
        match record.phase {
            HandoffPhase::Received(_) | HandoffPhase::Retired => {
                settle_copy(&mut self.trees.lineage, new, handoff);
            }
            _ => {
                let pending = LineageState::Pending {
                    handoff,
                    assign: held.assign,
                    dest: record.dest.clone(),
                };
                self.trees.lineage.insert(new, pending);
            }
        }
        Ok(())
    }

    /// The tree effects of a `Decided(Durable)` intent: retirements, then holds, then receipts; a rejected hold's or receipt's landed copy becomes `Stale`.
    pub fn apply_durable(&mut self, intent: &PublishIntent) -> DecidedEffects {
        let mut effects = DecidedEffects::default();
        for retire in &intent.retires {
            match self.try_retire(retire.0, retire.1, &retire.2) {
                Ok(()) => effects.retired.push(retire.clone()),
                Err(why) => effects.discarded_retires.push((retire.clone(), why)),
            }
        }
        for held in &intent.holds {
            match self.record_hold(held) {
                Ok(()) => effects.held.push(held.clone()),
                Err(why) => {
                    self.trees.lineage.entry(held.occurrence.clone()).or_insert(
                        LineageState::Stale {
                            handoff: held.handoff,
                        },
                    );
                    effects.ignored_holds.push((held.clone(), why));
                }
            }
        }
        for receipt in &intent.receives {
            match self.record_receipt(receipt.clone()) {
                Ok(()) => effects.received.push(receipt.clone()),
                Err(why) => {
                    self.trees
                        .lineage
                        .entry(receipt.dest_occurrence.clone())
                        .or_insert(LineageState::Stale {
                            handoff: receipt.handoff,
                        });
                    effects.rejected_receipts.push((receipt.clone(), why));
                }
            }
        }
        effects
    }
}

impl OwnershipAuthority {
    fn tracker(&mut self) -> HandoffTracker<'_> {
        HandoffTracker::new(&mut self.trees, &mut self.pending_log)
    }

    /// Opens a handoff, or composes with the open one whose active lineage holds `source`.
    pub fn begin(
        &mut self,
        source: OccurrenceRef,
        nodes: SmallVec<[Uuid; 4]>,
        to: SaveFile,
    ) -> Result<(HandoffGen, AssignmentToken), RetargetRefusal> {
        let (handoff, assign, _) = self.begin_with_transition(source, nodes, to)?;
        Ok((handoff, assign))
    }

    /// Refused while a decision of the source's handoff awaits its log force; a new handoff also needs the source record settled and still durable.
    pub fn begin_with_transition(
        &mut self,
        source: OccurrenceRef,
        nodes: SmallVec<[Uuid; 4]>,
        to: SaveFile,
    ) -> Result<(HandoffGen, AssignmentToken, HandoffTransition), RetargetRefusal> {
        let planned = plan_begin(&self.publications, &self.trees, source, nodes, to)?;
        self.tracker().commit(planned.entry);
        Ok((planned.handoff, planned.assign, planned.transition))
    }

    /// Refused without any change while an attempted decision of `handoff` awaits its log force.
    pub fn retarget(
        &mut self,
        handoff: HandoffGen,
        to: SaveFile,
    ) -> Result<(AssignmentToken, HandoffTransition), RetargetRefusal> {
        let planned = plan_retarget(&self.publications, &self.trees, handoff, to)?;
        self.tracker().commit(planned.entry);
        Ok((planned.assign, planned.transition))
    }

    pub fn owner_of_occurrence(&self, occ: &OccurrenceRef) -> OccurrenceOwner {
        occurrence_owner(&self.trees, occ)
    }

    /// Whether `(handoff, assign)` is the handoff's current active assignment.
    pub fn assignment_active(&self, handoff: HandoffGen, assign: AssignmentToken) -> bool {
        self.trees
            .handoffs
            .get(&handoff)
            .is_some_and(|r| r.phase == HandoffPhase::Open && r.active == assign)
    }

    /// The handoffs still waiting for a receipt whose active destination is `file`.
    pub fn open_handoffs_to(&self, file: &SaveFile) -> Vec<HandoffGen> {
        self.trees
            .handoffs
            .iter()
            .filter(|(_, record)| record.phase == HandoffPhase::Open && record.dest == *file)
            .map(|(handoff, _)| *handoff)
            .collect()
    }

    /// A cancelled write's receives, retires and holds move to the superseding job with exact re-pointed occurrences.
    pub fn forward_supersession(
        &self,
        cancelled: Obligations,
        into: &mut Obligations,
        remap: &BTreeMap<OccurrenceRef, OccurrenceRef>,
    ) -> Result<(), ForwardRefusal> {
        let named = cancelled
            .receives
            .iter()
            .map(|r| r.handoff)
            .chain(cancelled.retires.iter().map(|r| r.0))
            .chain(cancelled.holds.iter().map(|h| h.handoff));
        for handoff in named {
            if !self.trees.handoffs.contains_key(&handoff) {
                return Err(ForwardRefusal::UnknownHandoff(handoff));
            }
        }
        cancelled
            .forward_into(into, remap)
            .map_err(|MissingRemap(occ)| ForwardRefusal::MissingRemap(occ))
    }

    /// Validates the intent's tree obligations, registers it under the file fence, and queues its log entry.
    pub fn submit(&mut self, intent: PublishIntent) -> Result<(), SubmitRefusal> {
        check_obligations(&self.trees, &intent).map_err(SubmitRefusal::Obligation)?;
        let current = self.publications.last_decided_seq(&intent.target.file);
        check_lineage(&self.trees, current, &intent).map_err(SubmitRefusal::Obligation)?;
        self.publications
            .submit_intent(intent.clone())
            .map_err(SubmitRefusal::Publication)?;
        self.pending_log.push(LogEntry::Intent(intent));
        Ok(())
    }

    /// The only path that advances lineage, releases the fence and authorizes cleanup; its `Decided` entry is already durable.
    pub fn apply_forced_decision(
        &mut self,
        forced: ForcedDecision,
    ) -> Result<DecidedEffects, DecideRefusal> {
        let outcome = forced.outcome().clone();
        let intent = self.publications.commit_forced(forced)?;
        Ok(match outcome {
            Decision::Durable(_) => self.tracker().apply_durable(&intent),
            Decision::RolledBack(_) => DecidedEffects::default(),
        })
    }

    /// The `Retired` entry of a decided commit; its intent stays registered, and eligible for cleanup retries, until `retire_forced`.
    pub fn prepare_retirement(&self, id: CommitId) -> Result<LogEntry, RetireRefusal> {
        if self.publications.intent(id).is_none() {
            return Err(RetireRefusal::UnknownCommit);
        }
        if !self.publications.may_cleanup(id) {
            return Err(RetireRefusal::NotDecided);
        }
        Ok(LogEntry::Retired { id })
    }

    /// Drops the intent once its `Retired` entry is durable in the log.
    pub fn retire_forced(&mut self, id: CommitId) -> Result<(), RetireRefusal> {
        self.publications.retire(id).map(|_| ())
    }

    /// Rebuilds publication and lineage state from one log entry; appends nothing.
    pub fn replay(&mut self, entry: &LogEntry) -> Result<(), ReplayError> {
        match entry {
            LogEntry::Intent(intent) => {
                self.publications.replay_intent(intent.clone());
                Ok(())
            }
            LogEntry::Decided { id, outcome } => {
                let Some(intent) = self
                    .publications
                    .commit_decision(*id, outcome.clone())
                    .map_err(ReplayError::Decide)?
                else {
                    return Ok(());
                };
                if matches!(outcome, Decision::Durable(_)) {
                    let mut scratch = Vec::new();
                    HandoffTracker::new(&mut self.trees, &mut scratch).apply_durable(&intent);
                }
                Ok(())
            }
            LogEntry::Retired { id } => self
                .publications
                .retire(*id)
                .map(|_| ())
                .map_err(ReplayError::Retire),
            LogEntry::HandoffOpen { .. }
            | LogEntry::Retarget { .. }
            | LogEntry::Cancelled { .. } => self.replay_tree_entry(entry),
        }
    }

    /// Rebuilds tree state from one `HandoffOpen`, `Retarget` or `Cancelled` entry; appends nothing.
    pub(super) fn replay_tree_entry(&mut self, entry: &LogEntry) -> Result<(), ReplayError> {
        let mut scratch = Vec::new();
        if HandoffTracker::new(&mut self.trees, &mut scratch).apply(entry) {
            Ok(())
        } else {
            Err(ReplayError::TreeEntry)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::ownership::{Generation, Location, RegionFolder};
    use smallvec::smallvec;

    fn chunk_file(x: i32, z: i32) -> SaveFile {
        SaveFile::Region {
            dimension: "minecraft:overworld".into(),
            folder: RegionFolder::Entities,
            chunk_x: x,
            chunk_z: z,
        }
    }

    fn occ(file: SaveFile, seq: u64, uuid: Uuid) -> OccurrenceRef {
        OccurrenceRef {
            r#gen: RecordGen { file, seq },
            path: smallvec![0],
            root_uuid: uuid,
        }
    }

    fn absent_gen() -> Generation {
        Generation {
            at: Location::Absent,
            digest: [0; 16],
            len: 0,
        }
    }

    fn commit_durable(
        authority: &mut OwnershipAuthority,
        target: RecordGen,
        receives: SmallVec<[Receipt; 1]>,
        holds: SmallVec<[HeldOccurrence; 2]>,
    ) {
        let id = authority.fresh_commit();
        authority.acquire_fence(&target.file, id).unwrap();
        authority
            .submit(PublishIntent {
                id,
                target: target.clone(),
                old: absent_gen(),
                prepared: absent_gen(),
                receives,
                retires: SmallVec::new(),
                holds,
            })
            .unwrap();
        let prepared = authority
            .prepare_decision(id, Decision::Durable(target))
            .unwrap();
        authority.apply_forced_decision(prepared.forced()).unwrap();
        authority.retire_forced(id).unwrap();
    }

    #[test]
    fn begin_refuses_stale_source_after_durable_receipt_but_allows_dest_and_open_composition() {
        let mut authority = OwnershipAuthority::new();
        let file_a = chunk_file(0, 0);
        let file_b = chunk_file(1, 0);
        let file_c = chunk_file(2, 0);
        let uuid = [1, 2, 3, 4];

        let gen_a = authority.reserve_target(&file_a);
        commit_durable(
            &mut authority,
            gen_a.clone(),
            SmallVec::new(),
            SmallVec::new(),
        );
        let occ_a = occ(file_a.clone(), gen_a.seq, uuid);

        // Open A -> B, then compose A -> C and A -> B while open.
        let (h1, _a1, t1) = authority
            .begin_with_transition(occ_a.clone(), smallvec![uuid], file_b.clone())
            .unwrap();
        assert_eq!(t1, HandoffTransition::Opened);
        let (h1_retarget, _a2, t2) = authority
            .begin_with_transition(occ_a.clone(), smallvec![uuid], file_c.clone())
            .unwrap();
        assert_eq!(h1_retarget, h1);
        assert_eq!(t2, HandoffTransition::Retargeted);
        let (h1_back, a3, t3) = authority
            .begin_with_transition(occ_a.clone(), smallvec![uuid], file_b.clone())
            .unwrap();
        assert_eq!(h1_back, h1);
        assert_eq!(t3, HandoffTransition::Retargeted);

        // Durable receipt lands on B; A becomes Stale while A's record remains at gen_a.seq.
        let gen_b = authority.reserve_target(&file_b);
        let occ_b = occ(file_b.clone(), gen_b.seq, uuid);
        commit_durable(
            &mut authority,
            gen_b,
            smallvec![Receipt {
                handoff: h1,
                assign: a3,
                dest_occurrence: occ_b.clone(),
                subtree: [9; 16],
            }],
            SmallVec::new(),
        );
        assert_eq!(
            authority.owner_of_occurrence(&occ_a),
            OccurrenceOwner::Stale
        );
        assert_eq!(
            authority.owner_of_occurrence(&occ_b),
            OccurrenceOwner::Unmanaged
        );
        let _ = authority.take_log();

        // Late begin(A, C) must be refused and leave A Stale, B an Unmanaged chunk copy, and log empty.
        assert_eq!(
            authority.begin_with_transition(occ_a.clone(), smallvec![uuid], file_c.clone()),
            Err(RetargetRefusal::SourceNotDurable)
        );
        assert_eq!(
            authority.owner_of_occurrence(&occ_a),
            OccurrenceOwner::Stale
        );
        assert_eq!(
            authority.owner_of_occurrence(&occ_b),
            OccurrenceOwner::Unmanaged
        );
        assert!(authority.take_log().is_empty());

        // Starting the next handoff from received destination B succeeds.
        let (h2, a4, t4) = authority
            .begin_with_transition(occ_b.clone(), smallvec![uuid], file_c.clone())
            .unwrap();
        assert_ne!(h2, h1);
        assert_eq!(t4, HandoffTransition::Opened);

        // A pending unreceipted destination copy on C cannot open its own handoff.
        let gen_c = authority.reserve_target(&file_c);
        let occ_c_pending = occ(file_c.clone(), gen_c.seq, uuid);
        commit_durable(
            &mut authority,
            gen_c,
            SmallVec::new(),
            smallvec![HeldOccurrence {
                handoff: h2,
                assign: a4,
                previous: occ_b,
                occurrence: occ_c_pending.clone(),
            }],
        );
        assert!(matches!(
            authority.owner_of_occurrence(&occ_c_pending),
            OccurrenceOwner::Pending { handoff, assign, .. } if handoff == h2 && assign == a4
        ));
        assert_eq!(
            authority.begin_with_transition(occ_c_pending, smallvec![uuid], file_a),
            Err(RetargetRefusal::SourceNotDurable)
        );
    }

    #[test]
    fn a_settled_copy_is_unmanaged_in_a_chunk_and_durable_in_a_player_file() {
        let mut authority = OwnershipAuthority::new();
        let (chunk, player) = (chunk_file(0, 0), SaveFile::Player([0, 0, 0, 9]));
        let (uuid, other) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let ridden = occ(chunk.clone(), 0, uuid);
        let (h1, a1) = authority
            .begin(ridden.clone(), smallvec![uuid], player.clone())
            .unwrap();
        let gen_p = authority.reserve_target(&player);
        let carried = occ(player.clone(), gen_p.seq, uuid);
        commit_durable(
            &mut authority,
            gen_p,
            smallvec![Receipt {
                handoff: h1,
                assign: a1,
                dest_occurrence: carried.clone(),
                subtree: [0; 16],
            }],
            SmallVec::new(),
        );
        assert_eq!(
            authority.owner_of_occurrence(&carried),
            OccurrenceOwner::Durable
        );
        assert_eq!(
            authority.owner_of_occurrence(&ridden),
            OccurrenceOwner::Stale
        );

        let (h2, _) = authority
            .begin(carried.clone(), smallvec![uuid], chunk.clone())
            .unwrap();
        let (_, back) = authority.retarget(h2, player).unwrap();
        assert_eq!(back, HandoffTransition::CancelledToSource);
        assert_eq!(
            authority.owner_of_occurrence(&carried),
            OccurrenceOwner::Durable
        );

        let parked = occ(chunk_file(1, 0), 0, other);
        let (h3, _) = authority
            .begin(parked.clone(), smallvec![other], SaveFile::Player(other))
            .unwrap();
        assert_eq!(
            authority.owner_of_occurrence(&parked),
            OccurrenceOwner::Durable
        );
        let (_, back) = authority.retarget(h3, chunk_file(1, 0)).unwrap();
        assert_eq!(back, HandoffTransition::CancelledToSource);
        assert_eq!(
            authority.owner_of_occurrence(&parked),
            OccurrenceOwner::Unmanaged
        );
    }
}
