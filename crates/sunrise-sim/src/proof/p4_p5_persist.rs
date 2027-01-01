//! P4 save routes and record plans, P5 ownership authority over fences, recovery and exact lineage.
#[cfg(test)]
mod tests {
    use crate::save::handoff::{
        DecidedEffects, ForwardRefusal, HandoffTransition, HoldRefusal, ObligationRefusal,
        OccurrenceOwner, ReceiptRefusal, ReplayError, RetargetRefusal, SubmitRefusal,
    };
    use crate::save::ownership::{
        AssignmentToken, CommitId, DecideRefusal, Decision, FenceRefusal, FileFenceState,
        Generation, HandoffGen, HeldOccurrence, IntentRefusal, Location, LogEntry, Obligations,
        OccPath, OccurrenceRef, OwnershipAuthority, PhysicalSaveFile, PublishIntent, Receipt,
        RecordGen, RegionFolder, SaveFile, Selected, Uuid,
    };
    use crate::store::codec::{
        Anchor, BranchId, Eligibility, NESTED_TOP, NodeOutcome, OccurrenceSelection, PlanRoot,
        PlanState, Provenance, RecordOrigin, RecordPlan, RefusalOutput, RetainedBranch, Revision,
        SavePurpose, SectionLedger, SiblingMark, TopEncode,
    };
    use smallvec::SmallVec;
    use std::collections::BTreeMap;
    use sunrise_core::nbt::{Compound, JavaString, Tag};
    use sunrise_core::position::ChunkPos;

    fn chunk_file(x: i32, z: i32) -> SaveFile {
        SaveFile::Region {
            dimension: "minecraft:overworld".into(),
            folder: RegionFolder::Terrain,
            chunk_x: x,
            chunk_z: z,
        }
    }

    fn file(x: i32) -> SaveFile {
        chunk_file(x, 0)
    }

    fn uuid(n: i32) -> Uuid {
        [0, 0, 0, n]
    }

    fn gen_of(file: SaveFile, seq: u64) -> RecordGen {
        RecordGen { file, seq }
    }

    fn at(r#gen: &RecordGen, path: &[u16], root: Uuid) -> OccurrenceRef {
        OccurrenceRef {
            r#gen: r#gen.clone(),
            path: OccPath::from_slice(path),
            root_uuid: root,
        }
    }

    fn generation(tag: u8) -> Generation {
        Generation {
            at: Location::Absent,
            digest: [tag; 16],
            len: u32::from(tag),
        }
    }

    fn blank(id: CommitId, target: RecordGen) -> PublishIntent {
        PublishIntent {
            id,
            target,
            old: generation(1),
            prepared: generation(2),
            receives: SmallVec::new(),
            retires: SmallVec::new(),
            holds: SmallVec::new(),
        }
    }

    fn stage(
        auth: &mut OwnershipAuthority,
        target_file: &SaveFile,
        edit: impl FnOnce(&mut PublishIntent),
    ) -> Result<(CommitId, RecordGen), SubmitRefusal> {
        let id = auth.fresh_commit();
        auth.acquire_fence(target_file, id)
            .expect("the fence is free");
        let target = auth.reserve_target(target_file);
        let mut intent = blank(id, target.clone());
        edit(&mut intent);
        auth.submit(intent)?;
        Ok((id, target))
    }

    fn decide(
        auth: &mut OwnershipAuthority,
        id: CommitId,
        outcome: Decision,
    ) -> Result<(DecidedEffects, LogEntry), DecideRefusal> {
        let prepared = auth.prepare_decision(id, outcome)?;
        let entry = prepared.entry();
        let effects = auth.apply_forced_decision(prepared.forced())?;
        Ok((effects, entry))
    }

    fn settle(auth: &mut OwnershipAuthority, id: CommitId, outcome: Decision) -> DecidedEffects {
        decide(auth, id, outcome).unwrap().0
    }

    fn settle_logged(
        auth: &mut OwnershipAuthority,
        log: &mut Vec<LogEntry>,
        id: CommitId,
        outcome: Decision,
    ) -> DecidedEffects {
        log.extend(auth.take_log());
        let (effects, entry) = decide(auth, id, outcome).unwrap();
        log.push(entry);
        effects
    }

    fn replayed(log: &[LogEntry]) -> OwnershipAuthority {
        let mut auth = OwnershipAuthority::new();
        for entry in log {
            auth.replay(entry).unwrap();
        }
        auth
    }

    fn receive(
        handoff: HandoffGen,
        assign: AssignmentToken,
        path: &'static [u16],
    ) -> impl FnOnce(&mut PublishIntent) {
        move |intent: &mut PublishIntent| {
            let dest_occurrence = at(&intent.target, path, uuid(7));
            intent.receives.push(Receipt {
                handoff,
                assign,
                dest_occurrence,
                subtree: [0; 16],
            });
        }
    }

    fn hold(
        handoff: HandoffGen,
        assign: AssignmentToken,
        previous: OccurrenceRef,
        path: &'static [u16],
    ) -> impl FnOnce(&mut PublishIntent) {
        move |intent: &mut PublishIntent| {
            let occurrence = at(&intent.target, path, uuid(7));
            intent.holds.push(HeldOccurrence {
                handoff,
                assign,
                previous,
                occurrence,
            });
        }
    }

    // A predecessor the check ignores: the destination holds no occurrence yet.
    fn nowhere() -> OccurrenceRef {
        at(&gen_of(file(99), 0), &[], uuid(7))
    }

    fn open_handoff(
        auth: &mut OwnershipAuthority,
        to: SaveFile,
    ) -> (OccurrenceRef, HandoffGen, AssignmentToken) {
        let source = at(&gen_of(file(0), 0), &[0], uuid(7));
        let (handoff, assign) = auth
            .begin(source.clone(), SmallVec::from_slice(&[uuid(7)]), to)
            .unwrap();
        (source, handoff, assign)
    }

    #[test]
    fn inspect_encodes_a_mounted_occurrence_with_or_without_its_id() {
        for with_id in [true, false] {
            let route = SavePurpose::Inspect { with_id }.route();
            assert_eq!(
                route.select,
                OccurrenceSelection::RequestedLive { mounted: true }
            );
            assert_eq!(route.top, TopEncode::SaveWithoutId { with_id });
            assert_eq!(route.eligibility, Eligibility::AnyLive);
            assert!(!route.can_refuse());
            assert_eq!(route.refusal_output(), None);
        }
        for purpose in [SavePurpose::Transfer, SavePurpose::Clone] {
            let route = purpose.route();
            assert_eq!(
                route.select,
                OccurrenceSelection::RequestedLive { mounted: true }
            );
            assert_eq!(route.top, TopEncode::SaveWithoutId { with_id: false });
        }
    }

    #[test]
    fn structure_keeps_a_refused_row_as_an_empty_top_row() {
        let route = SavePurpose::Structure.route();
        assert_eq!(route.top, TopEncode::Save);
        assert_eq!(route.select, OccurrenceSelection::TypedBox);
        assert!(route.can_refuse());
        assert_eq!(route.on_refusal, RefusalOutput::EmptyTopRow);
        assert_eq!(route.refusal_output(), Some(RefusalOutput::EmptyTopRow));
        assert_eq!(
            SavePurpose::ChunkSave.route().refusal_output(),
            Some(RefusalOutput::Omit)
        );
        assert_eq!(
            SavePurpose::PlayerLogout.route().select,
            OccurrenceSelection::RootVehicle
        );
        assert_eq!(
            SavePurpose::PlayerLogout.route().eligibility,
            Eligibility::SolePlayerRoot
        );
    }

    #[test]
    fn nested_rows_use_save_as_passenger_under_every_route() {
        assert_eq!(NESTED_TOP, TopEncode::SaveAsPassenger);
        assert!(NESTED_TOP.can_refuse());
        assert_eq!(SavePurpose::ALL.len(), 7);
        for purpose in SavePurpose::ALL {
            let route = purpose.route();
            assert_eq!(route.purpose, purpose);
            assert_ne!(route.top, NESTED_TOP);
        }
    }

    fn branch(
        id: u64,
        anchor: Anchor<u32>,
        after: Option<SiblingMark<u32>>,
        ordinal: u16,
    ) -> RetainedBranch<u32> {
        let mut tag = Compound::new();
        tag.insert(
            JavaString::from("id"),
            Tag::String(JavaString::from("minecraft:zombie")),
        );
        let intake = Provenance {
            origin: RecordOrigin::Pending { rev: 1 },
            path: OccPath::from_slice(&[ordinal]),
        };
        RetainedBranch {
            id: BranchId(id),
            anchor,
            after,
            ordinal,
            tag,
            intake,
        }
    }

    #[test]
    fn retained_branches_keep_their_captured_order_through_sibling_marks() {
        let root = Anchor::Root {
            chunk: ChunkPos::new(3, -2),
            rank: 4,
        };
        let ledger = SectionLedger {
            roots: vec![
                branch(1, root, None, 0),
                branch(2, root, Some(SiblingMark::Branch(BranchId(1))), 1),
                branch(3, root, Some(SiblingMark::Live(77)), 2),
                branch(4, Anchor::Branch(BranchId(2)), None, 0),
            ],
        };
        let ordinals: Vec<u16> = ledger
            .roots
            .iter()
            .filter(|b| b.anchor == root)
            .map(|b| b.ordinal)
            .collect();
        assert_eq!(ordinals, [0, 1, 2]);
        let follows: Vec<Option<SiblingMark<u32>>> = ledger.roots.iter().map(|b| b.after).collect();
        assert_eq!(follows[0], None);
        assert_eq!(follows[1], Some(SiblingMark::Branch(BranchId(1))));
        assert_eq!(follows[2], Some(SiblingMark::Live(77)));
        assert_eq!(ledger.roots[3].anchor, Anchor::Branch(BranchId(2)));
        assert!(SectionLedger::<u32>::default().roots.is_empty());
        assert!(BranchId(1) < BranchId(2) && Revision(1) < Revision(2));
    }

    #[test]
    fn a_record_plan_keeps_root_order_and_fences_the_previous_generation() {
        let source = Provenance {
            origin: RecordOrigin::Region {
                chunk: ChunkPos::new(0, 0),
                rev: 5,
            },
            path: OccPath::new(),
        };
        let mut plan = RecordPlan::<u32> {
            source,
            revision: 5,
            roots: vec![
                PlanRoot {
                    uuid: uuid(1),
                    outcome: NodeOutcome::Accepted(10),
                },
                PlanRoot {
                    uuid: uuid(2),
                    outcome: NodeOutcome::Opaque {
                        branch: BranchId(1),
                    },
                },
                PlanRoot {
                    uuid: uuid(3),
                    outcome: NodeOutcome::Refused {
                        why: (),
                        branch: BranchId(2),
                    },
                },
            ],
            state: PlanState::Staged,
            target: None,
        };
        let uuids: Vec<Uuid> = plan.roots.iter().map(|r| r.uuid).collect();
        assert_eq!(uuids, [uuid(1), uuid(2), uuid(3)]);
        assert_eq!(plan.roots[0].outcome, NodeOutcome::Accepted(10));
        for (state, authoritative) in [
            (PlanState::Staged, false),
            (PlanState::Published, false),
            (PlanState::Committing(CommitId(9)), true),
            (PlanState::Durable(Revision(6)), false),
            (PlanState::Retired, false),
        ] {
            plan.state = state;
            assert_eq!(plan.previous_generation_authoritative(), authoritative);
        }
    }

    #[test]
    fn pinned_generations_stay_until_decided_and_recovery_is_repeatable() {
        let f = file(0);
        let mut before = OwnershipAuthority::new();
        let (id, target) = stage(&mut before, &f, |_| {}).unwrap();
        assert!(!before.may_cleanup(id));
        assert!(!before.may_cleanup(CommitId(999)));
        let log = before.take_log();
        assert_eq!(log.len(), 1);
        for _ in 0..2 {
            let mut reopened = OwnershipAuthority::new();
            for entry in &log {
                reopened.replay(entry).unwrap();
            }
            assert!(reopened.blocks_readers(&f));
            assert!(!reopened.may_cleanup(id));
            assert_eq!(
                reopened.publications().fence_state(&f),
                FileFenceState::Uncertain { commit: id }
            );
            assert_eq!(reopened.reconcile_order(), vec![id]);
            assert_eq!(
                reopened.select_install(id, Selected::Old).unwrap(),
                &generation(1)
            );
            assert_eq!(
                reopened.select_install(id, Selected::New).unwrap(),
                &generation(2)
            );
            assert!(!reopened.may_cleanup(id));
        }
        let mut reopened = replayed(&log);
        let kept = gen_of(f.clone(), target.seq);
        let (_, decided) = decide(&mut reopened, id, Decision::RolledBack(kept.clone())).unwrap();
        assert!(reopened.may_cleanup(id));
        assert!(!reopened.blocks_readers(&f));
        assert_eq!(
            reopened.publications().fence_state(&f),
            FileFenceState::Free
        );
        assert_eq!(
            reopened.publications().decision(id),
            Some(&Decision::RolledBack(kept))
        );
        assert!(reopened.select_install(id, Selected::Old).is_err());
        let mut full = log.clone();
        full.push(decided);
        let third = replayed(&full);
        assert!(third.may_cleanup(id) && !third.blocks_readers(&f));
        assert_eq!(third.publications().fence_state(&f), FileFenceState::Free);
    }

    #[test]
    fn a_failed_intent_force_stays_fenced_and_the_decided_sequence_fences_older_targets() {
        let mut auth = OwnershipAuthority::new();
        let f = file(0);
        let (first, t0) = stage(&mut auth, &f, |_| {}).unwrap();
        assert!(auth.mark_uncertain(first));
        assert_eq!(
            auth.publications().fence_state(&f),
            FileFenceState::Uncertain { commit: first }
        );
        assert!(auth.blocks_readers(&f));
        let other = auth.fresh_commit();
        assert_eq!(
            auth.acquire_fence(&f, other),
            Err(FenceRefusal::Uncertain { by: first })
        );
        assert_eq!(auth.supersession_fence(&t0), None);
        settle(&mut auth, first, Decision::Durable(t0.clone()));
        assert_eq!(auth.publications().fence_state(&f), FileFenceState::Free);
        assert!(!auth.blocks_readers(&f));
        assert_eq!(auth.supersession_fence(&t0), Some(t0.clone()));
        let (second, t1) = stage(&mut auth, &f, |_| {}).unwrap();
        assert_eq!(t1.seq, 1);
        settle(&mut auth, second, Decision::Durable(t1.clone()));
        let late = auth.fresh_commit();
        auth.acquire_fence(&f, late).unwrap();
        assert_eq!(
            auth.submit(blank(late, t0.clone())),
            Err(SubmitRefusal::Publication(IntentRefusal::StaleTarget {
                last_decided_seq: 1
            }))
        );
        assert_eq!(auth.supersession_fence(&t0), Some(t1.clone()));
        assert_eq!(auth.supersession_fence(&gen_of(f, 2)), None);
    }

    #[test]
    fn a_replayed_older_intent_cannot_decide_durable_after_a_newer_one() {
        let f = file(0);
        let (old, new) = (CommitId(1), CommitId(2));
        let mut auth = OwnershipAuthority::new();
        auth.replay(&LogEntry::Intent(blank(old, gen_of(f.clone(), 0))))
            .unwrap();
        auth.replay(&LogEntry::Intent(blank(new, gen_of(f.clone(), 1))))
            .unwrap();
        assert_eq!(auth.reconcile_order(), vec![old, new]);
        settle(&mut auth, new, Decision::Durable(gen_of(f.clone(), 1)));
        assert_eq!(
            auth.prepare_decision(old, Decision::Durable(gen_of(f.clone(), 0)))
                .map(|prepared| prepared.id()),
            Err(DecideRefusal::Superseded {
                last_decided_seq: 1
            })
        );
        assert!(decide(&mut auth, old, Decision::RolledBack(gen_of(f, 1))).is_ok());
    }

    #[test]
    fn two_chunks_of_one_region_are_distinct_publication_subjects() {
        let (a, b) = (chunk_file(0, 0), chunk_file(0, 1));
        assert_ne!(a, b);
        assert_eq!(a.physical_file(), b.physical_file());
        assert_eq!(
            a.physical_file(),
            PhysicalSaveFile::Region {
                dimension: "minecraft:overworld".into(),
                folder: RegionFolder::Terrain,
                region: [0, 0]
            }
        );
        assert_eq!((a.region_slot(), b.region_slot()), (Some(0), Some(32)));
        assert_eq!(chunk_file(31, 0).region_slot(), Some(31));
        let far = chunk_file(32, -1);
        assert_eq!(far.region_slot(), Some(31 * 32));
        assert_eq!(
            far.physical_file(),
            PhysicalSaveFile::Region {
                dimension: "minecraft:overworld".into(),
                folder: RegionFolder::Terrain,
                region: [1, -1]
            }
        );
        assert_eq!(chunk_file(-1, -1).region_slot(), Some(1023));
        let entities = SaveFile::Region {
            dimension: "minecraft:overworld".into(),
            folder: RegionFolder::Entities,
            chunk_x: 0,
            chunk_z: 0,
        };
        assert_ne!(entities, a);
        assert_ne!(entities.physical_file(), a.physical_file());
        assert_eq!(SaveFile::Player(uuid(1)).region_slot(), None);
        let mut auth = OwnershipAuthority::new();
        let (_, handoff, _) = open_handoff(&mut auth, b.clone());
        let (_, to_third) = auth.retarget(handoff, chunk_file(0, 2)).unwrap();
        let (_, to_b) = auth.retarget(handoff, b).unwrap();
        assert_eq!(
            (to_third, to_b),
            (HandoffTransition::Retargeted, HandoffTransition::Retargeted)
        );
        let (_, back) = auth.retarget(handoff, a).unwrap();
        assert_eq!(back, HandoffTransition::CancelledToSource);
    }

    #[test]
    fn two_chunk_fences_in_one_region_do_not_block_each_other() {
        let mut auth = OwnershipAuthority::new();
        let (a, b) = (chunk_file(0, 0), chunk_file(0, 1));
        let (first, _) = stage(&mut auth, &a, |_| {}).unwrap();
        let (second, _) = stage(&mut auth, &b, |_| {}).unwrap();
        assert!(auth.blocks_readers(&a) && auth.blocks_readers(&b));
        assert!(!auth.blocks_readers(&chunk_file(0, 2)));
        let kept = gen_of(a.clone(), 0);
        settle(&mut auth, first, Decision::RolledBack(kept));
        assert!(!auth.blocks_readers(&a));
        assert!(auth.blocks_readers(&b));
        assert_eq!(
            auth.publications().fence_state(&b),
            FileFenceState::Held { commit: second }
        );
    }

    #[test]
    fn a_decision_changes_nothing_until_its_log_force_succeeds() {
        let mut auth = OwnershipAuthority::new();
        let (source, handoff, assign) = open_handoff(&mut auth, file(1));
        let (id, target) = stage(&mut auth, &file(1), receive(handoff, assign, &[0])).unwrap();
        let dest = at(&target, &[0], uuid(7));
        let prepared = auth
            .prepare_decision(id, Decision::Durable(target.clone()))
            .unwrap();
        assert_eq!(
            prepared.entry(),
            LogEntry::Decided {
                id,
                outcome: Decision::Durable(target.clone())
            }
        );
        assert!(!auth.may_cleanup(id));
        assert!(auth.blocks_readers(&file(1)));
        assert_eq!(
            auth.publications().fence_state(&file(1)),
            FileFenceState::Held { commit: id }
        );
        assert_eq!(auth.supersession_fence(&target), None);
        assert_eq!(auth.owner_of_occurrence(&dest), OccurrenceOwner::Unmanaged);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Durable);
        let successor = auth.fresh_commit();
        assert_eq!(
            auth.acquire_fence(&file(1), successor),
            Err(FenceRefusal::Held { by: id })
        );
        assert!(auth.mark_uncertain(id));
        assert_eq!(
            auth.publications().fence_state(&file(1)),
            FileFenceState::Uncertain { commit: id }
        );
        assert!(!auth.may_cleanup(id) && auth.blocks_readers(&file(1)));
        let first_entry = prepared.entry();
        drop(prepared);
        assert!(!auth.may_cleanup(id) && auth.blocks_readers(&file(1)));
        let retry = auth
            .prepare_decision(id, Decision::Durable(target.clone()))
            .unwrap();
        assert_eq!(retry.entry(), first_entry);
        assert!(!auth.may_cleanup(id) && auth.blocks_readers(&file(1)));
        let effects = auth.apply_forced_decision(retry.forced()).unwrap();
        assert_eq!(effects.received.len(), 1);
        assert!(auth.may_cleanup(id) && !auth.blocks_readers(&file(1)));
        assert_eq!(
            auth.publications().fence_state(&file(1)),
            FileFenceState::Free
        );
        assert_eq!(auth.owner_of_occurrence(&dest), OccurrenceOwner::Unmanaged);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Stale);
    }

    #[test]
    fn a_latched_decision_survives_a_failed_force_and_replays_once() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (source, handoff, assign) = open_handoff(&mut auth, file(1));
        let (id, target) = stage(&mut auth, &file(1), receive(handoff, assign, &[0])).unwrap();
        let dest = at(&target, &[0], uuid(7));
        log.extend(auth.take_log());
        let durable = Decision::Durable(target.clone());
        let first = auth.prepare_decision(id, durable.clone()).unwrap();
        let entry = first.entry();
        assert!(auth.mark_uncertain(id));
        drop(first);
        let conflicting = auth.prepare_decision(id, Decision::RolledBack(target.clone()));
        assert_eq!(
            conflicting.map(|prepared| prepared.id()),
            Err(DecideRefusal::ConflictingDecision {
                latched: durable.clone()
            })
        );
        let retry = auth.prepare_decision(id, durable.clone()).unwrap();
        assert_eq!(retry.entry(), entry);
        assert!(!auth.may_cleanup(id) && auth.blocks_readers(&file(1)));
        assert_eq!(
            auth.publications().fence_state(&file(1)),
            FileFenceState::Uncertain { commit: id }
        );
        auth.apply_forced_decision(retry.forced()).unwrap();
        assert_eq!(
            auth.prepare_decision(id, durable.clone())
                .map(|prepared| prepared.id()),
            Err(DecideRefusal::AlreadyDecided)
        );
        log.push(entry.clone());
        log.push(entry.clone());
        for owner in [&auth, &replayed(&log)] {
            assert!(owner.may_cleanup(id) && !owner.blocks_readers(&file(1)));
            assert_eq!(
                owner.publications().fence_state(&file(1)),
                FileFenceState::Free
            );
            assert_eq!(owner.publications().decision(id), Some(&durable));
            assert_eq!(owner.owner_of_occurrence(&dest), OccurrenceOwner::Unmanaged);
            assert_eq!(owner.owner_of_occurrence(&source), OccurrenceOwner::Stale);
        }
        let mut conflicted = replayed(&log);
        let rival = LogEntry::Decided {
            id,
            outcome: Decision::RolledBack(target),
        };
        assert_eq!(
            conflicted.replay(&rival),
            Err(ReplayError::Decide(DecideRefusal::ConflictingDecision {
                latched: durable
            }))
        );
    }

    #[test]
    fn a_source_rewrite_hold_survives_a_destination_retarget() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (source, handoff, to_b) = open_handoff(&mut auth, file(1));
        let (a_id, a_target) = stage(
            &mut auth,
            &file(0),
            hold(handoff, to_b, source.clone(), &[2]),
        )
        .unwrap();
        let a_occ = at(&a_target, &[2], uuid(7));
        let (to_c, _) = auth.retarget(handoff, file(2)).unwrap();
        assert!(!auth.assignment_active(handoff, to_b));
        let effects = settle_logged(&mut auth, &mut log, a_id, Decision::Durable(a_target));
        assert_eq!(effects.held.len(), 1);
        assert!(effects.ignored_holds.is_empty());
        assert_eq!(auth.owner_of_occurrence(&a_occ), OccurrenceOwner::Durable);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Stale);
        assert_eq!(auth.trees().handoff(handoff).unwrap().source, a_occ);
        let (c_id, c_target) = stage(&mut auth, &file(2), receive(handoff, to_c, &[0])).unwrap();
        let c_occ = at(&c_target, &[0], uuid(7));
        let effects = settle_logged(&mut auth, &mut log, c_id, Decision::Durable(c_target));
        assert_eq!(effects.received.len(), 1);
        log.extend(auth.take_log());
        for owner in [&auth, &replayed(&log)] {
            assert_eq!(owner.owner_of_occurrence(&a_occ), OccurrenceOwner::Stale);
            assert_eq!(owner.owner_of_occurrence(&source), OccurrenceOwner::Stale);
            assert_eq!(
                owner.owner_of_occurrence(&c_occ),
                OccurrenceOwner::Unmanaged
            );
        }
    }

    #[test]
    fn a_rejected_hold_that_lands_durable_is_stale_not_unmanaged() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (_, handoff, to_b) = open_handoff(&mut auth, file(1));
        let (id, target) =
            stage(&mut auth, &file(1), hold(handoff, to_b, nowhere(), &[0])).unwrap();
        let landed = at(&target, &[0], uuid(7));
        auth.retarget(handoff, file(2)).unwrap();
        let effects = settle_logged(&mut auth, &mut log, id, Decision::Durable(target));
        assert!(effects.held.is_empty());
        assert_eq!(effects.ignored_holds.len(), 1);
        log.extend(auth.take_log());
        for owner in [&auth, &replayed(&log)] {
            assert_eq!(owner.owner_of_occurrence(&landed), OccurrenceOwner::Stale);
        }
    }

    #[test]
    fn an_uncertain_decision_blocks_a_dependent_retarget_until_it_settles() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (source, handoff, to_b) = open_handoff(&mut auth, file(1));
        let (id, target) = stage(&mut auth, &file(1), receive(handoff, to_b, &[0])).unwrap();
        let dest = at(&target, &[0], uuid(7));
        log.extend(auth.take_log());
        let durable = Decision::Durable(target);
        let first = auth.prepare_decision(id, durable.clone()).unwrap();
        let entry = first.entry();
        assert!(auth.mark_uncertain(id));
        drop(first);
        let refused = RetargetRefusal::PendingDecision { commit: id };
        assert_eq!(auth.retarget(handoff, file(2)), Err(refused.clone()));
        assert_eq!(
            auth.begin(source.clone(), SmallVec::from_slice(&[uuid(7)]), file(2)),
            Err(refused)
        );
        assert!(auth.take_log().is_empty());
        assert!(auth.assignment_active(handoff, to_b));
        let retry = auth.prepare_decision(id, durable).unwrap();
        assert_eq!(retry.entry(), entry);
        let effects = auth.apply_forced_decision(retry.forced()).unwrap();
        assert_eq!(effects.received.len(), 1);
        assert_eq!(
            auth.retarget(handoff, file(2)),
            Err(RetargetRefusal::NotOpen)
        );
        assert!(auth.take_log().is_empty());
        log.push(entry.clone());
        log.push(entry);
        let reopened = replayed(&log);
        for occ in [&source, &dest] {
            assert_eq!(
                reopened.owner_of_occurrence(occ),
                auth.owner_of_occurrence(occ)
            );
        }
        assert_eq!(auth.owner_of_occurrence(&dest), OccurrenceOwner::Unmanaged);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Stale);
    }

    #[test]
    fn a_source_rewrite_cancelled_back_to_a_chunk_lands_unmanaged_on_its_exact_predecessor() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (a0, handoff, to_b) = open_handoff(&mut auth, file(1));
        let (a_id, a_target) =
            stage(&mut auth, &file(0), hold(handoff, to_b, a0.clone(), &[2])).unwrap();
        let a1 = at(&a_target, &[2], uuid(7));
        let (closing, transition) = auth.retarget(handoff, file(0)).unwrap();
        assert_eq!(transition, HandoffTransition::CancelledToSource);
        assert!(closing != to_b && !auth.assignment_active(handoff, to_b));
        let effects = settle_logged(&mut auth, &mut log, a_id, Decision::Durable(a_target));
        assert_eq!(effects.held.len(), 1);
        assert!(effects.ignored_holds.is_empty());
        let forged = stage(&mut auth, &file(0), hold(handoff, to_b, a0.clone(), &[3]));
        let Err(SubmitRefusal::Obligation(ObligationRefusal::Hold(_, why))) = forged else {
            panic!("a hold on a superseded predecessor must be refused");
        };
        assert_eq!(why, HoldRefusal::SourceMismatch);
        log.extend(auth.take_log());
        for owner in [&auth, &replayed(&log)] {
            assert_eq!(owner.owner_of_occurrence(&a1), OccurrenceOwner::Unmanaged);
            assert_eq!(owner.owner_of_occurrence(&a0), OccurrenceOwner::Stale);
            assert_eq!(owner.trees().handoff(handoff).unwrap().source, a1);
        }
    }

    #[test]
    fn a_retarget_back_to_an_earlier_destination_mints_a_fresh_token() {
        let mut auth = OwnershipAuthority::new();
        let (source, handoff, first_b) = open_handoff(&mut auth, file(1));
        let (to_c, via_c) = auth.retarget(handoff, file(2)).unwrap();
        let (second_b, via_b) = auth.retarget(handoff, file(1)).unwrap();
        assert_eq!(
            (via_c, via_b),
            (HandoffTransition::Retargeted, HandoffTransition::Retargeted)
        );
        assert!(first_b != to_c && to_c != second_b && first_b != second_b);
        assert!(!auth.assignment_active(handoff, first_b));
        assert!(auth.assignment_active(handoff, second_b));
        let refused = stage(&mut auth, &file(7), receive(handoff, first_b, &[0]));
        let Err(SubmitRefusal::Obligation(ObligationRefusal::Receipt(receipt, why))) = refused
        else {
            panic!("a stale first-B snapshot must be refused at submit");
        };
        assert_eq!(
            (receipt.assign, why),
            (
                first_b,
                ReceiptRefusal::StaleAssignment { active: second_b }
            )
        );
        let (id, target) = stage(&mut auth, &file(1), receive(handoff, second_b, &[0])).unwrap();
        let dest = at(&target, &[0], uuid(7));
        let effects = settle(&mut auth, id, Decision::Durable(target));
        assert_eq!(effects.received.len(), 1);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Stale);
        assert_eq!(auth.owner_of_occurrence(&dest), OccurrenceOwner::Unmanaged);
        let again = stage(&mut auth, &file(1), receive(handoff, second_b, &[1]));
        assert!(matches!(
            again,
            Err(SubmitRefusal::Obligation(ObligationRefusal::Receipt(
                _,
                ReceiptRefusal::NotOpen
            )))
        ));
    }

    #[test]
    fn a_landed_copy_of_a_superseded_assignment_is_stale_at_runtime_and_in_replay() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (source, handoff, to_b) = open_handoff(&mut auth, file(1));
        let (b_id, b_target) = stage(&mut auth, &file(1), receive(handoff, to_b, &[0])).unwrap();
        let b_occ = at(&b_target, &[0], uuid(7));
        let (to_c, _) = auth.retarget(handoff, file(2)).unwrap();
        let effects = settle_logged(&mut auth, &mut log, b_id, Decision::Durable(b_target));
        assert!(effects.received.is_empty());
        assert_eq!(effects.rejected_receipts.len(), 1);
        assert_eq!(
            effects.rejected_receipts[0].1,
            ReceiptRefusal::StaleAssignment { active: to_c }
        );
        assert_eq!(auth.owner_of_occurrence(&b_occ), OccurrenceOwner::Stale);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Durable);
        let (c_id, c_target) = stage(&mut auth, &file(2), receive(handoff, to_c, &[0])).unwrap();
        let c_occ = at(&c_target, &[0], uuid(7));
        let effects = settle_logged(&mut auth, &mut log, c_id, Decision::Durable(c_target));
        assert_eq!(effects.received.len(), 1);
        log.extend(auth.take_log());
        for owner in [&auth, &replayed(&log)] {
            assert_eq!(owner.owner_of_occurrence(&b_occ), OccurrenceOwner::Stale);
            assert_eq!(
                owner.owner_of_occurrence(&c_occ),
                OccurrenceOwner::Unmanaged
            );
            assert_eq!(owner.owner_of_occurrence(&source), OccurrenceOwner::Stale);
        }
    }

    #[test]
    fn a_destination_rewrite_after_the_source_retires_continues_the_lineage() {
        let mut auth = OwnershipAuthority::new();
        let mut log = Vec::new();
        let (source, handoff, assign) = open_handoff(&mut auth, file(1));
        let (recv, recv_target) =
            stage(&mut auth, &file(1), receive(handoff, assign, &[0])).unwrap();
        let first = at(&recv_target, &[0], uuid(7));
        settle_logged(&mut auth, &mut log, recv, Decision::Durable(recv_target));
        let (retire, retire_target) = stage(&mut auth, &file(0), |intent| {
            intent.retires.push((handoff, assign, source.clone()));
        })
        .unwrap();
        let effects = settle_logged(
            &mut auth,
            &mut log,
            retire,
            Decision::Durable(retire_target),
        );
        assert_eq!(effects.retired.len(), 1);
        let (rewrite, rewrite_target) = stage(
            &mut auth,
            &file(1),
            hold(handoff, assign, first.clone(), &[3]),
        )
        .unwrap();
        let second = at(&rewrite_target, &[3], uuid(7));
        let effects = settle_logged(
            &mut auth,
            &mut log,
            rewrite,
            Decision::Durable(rewrite_target),
        );
        assert_eq!(effects.held.len(), 1);
        assert!(effects.ignored_holds.is_empty());
        let (again, again_target) = stage(
            &mut auth,
            &file(1),
            hold(handoff, assign, second.clone(), &[4]),
        )
        .unwrap();
        let third = at(&again_target, &[4], uuid(7));
        settle_logged(&mut auth, &mut log, again, Decision::Durable(again_target));
        log.extend(auth.take_log());
        for owner in [&auth, &replayed(&log)] {
            assert_eq!(
                owner.trees().handoff(handoff).unwrap().dest_occ,
                Some(third.clone())
            );
            assert_eq!(
                owner.owner_of_occurrence(&third),
                OccurrenceOwner::Unmanaged
            );
            assert_eq!(owner.owner_of_occurrence(&second), OccurrenceOwner::Stale);
            assert_eq!(owner.owner_of_occurrence(&first), OccurrenceOwner::Stale);
            assert_eq!(owner.owner_of_occurrence(&source), OccurrenceOwner::Stale);
        }
    }

    #[test]
    fn a_retarget_to_the_origin_collapses_to_a_cancellation() {
        let mut auth = OwnershipAuthority::new();
        let (_, handoff, first) = open_handoff(&mut auth, file(1));
        let (closing, transition) = auth.retarget(handoff, file(0)).unwrap();
        assert_eq!(transition, HandoffTransition::CancelledToSource);
        assert_ne!(closing, first);
        assert!(auth.retarget(handoff, file(2)).is_err());
    }

    #[test]
    fn an_independent_same_uuid_occurrence_in_an_untouched_level_is_unmanaged() {
        let mut auth = OwnershipAuthority::new();
        let (source, handoff, assign) = open_handoff(&mut auth, file(1));
        let untouched = at(&gen_of(file(9), 0), &[0], uuid(7));
        assert_eq!(source.root_uuid, untouched.root_uuid);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Durable);
        assert_eq!(
            auth.owner_of_occurrence(&untouched),
            OccurrenceOwner::Unmanaged
        );
        let (id, target) =
            stage(&mut auth, &file(1), hold(handoff, assign, nowhere(), &[0])).unwrap();
        let held = at(&target, &[0], uuid(7));
        settle(&mut auth, id, Decision::Durable(target));
        assert_eq!(
            auth.owner_of_occurrence(&held),
            OccurrenceOwner::Pending {
                handoff,
                assign,
                dest: file(1)
            }
        );
        assert_eq!(
            auth.owner_of_occurrence(&untouched),
            OccurrenceOwner::Unmanaged
        );
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Durable);
    }

    #[test]
    fn a_superseding_write_moves_the_held_occurrence_to_its_new_path() {
        let mut auth = OwnershipAuthority::new();
        let (source, handoff, assign) = open_handoff(&mut auth, file(1));
        let first_target = auth.reserve_target(&file(1));
        let second_target = auth.reserve_target(&file(1));
        let old = at(&first_target, &[0], uuid(7));
        let new = at(&second_target, &[1], uuid(7));
        let cancelled = Obligations {
            receives: SmallVec::new(),
            retires: SmallVec::from_vec(vec![(handoff, assign, source.clone())]),
            holds: SmallVec::from_vec(vec![HeldOccurrence {
                handoff,
                assign,
                previous: nowhere(),
                occurrence: old.clone(),
            }]),
        };
        let remap = BTreeMap::from([(old.clone(), new.clone())]);
        let mut into = Obligations::default();
        auth.forward_supersession(cancelled.clone(), &mut into, &remap)
            .unwrap();
        auth.forward_supersession(cancelled.clone(), &mut into, &remap)
            .unwrap();
        assert_eq!(into.holds.len(), 1);
        assert_eq!(
            into.holds[0],
            HeldOccurrence {
                handoff,
                assign,
                previous: nowhere(),
                occurrence: new.clone()
            }
        );
        assert_eq!(into.retires, cancelled.retires);
        assert_eq!(
            auth.forward_supersession(
                cancelled.clone(),
                &mut Obligations::default(),
                &BTreeMap::new()
            ),
            Err(ForwardRefusal::MissingRemap(old.clone()))
        );
        let id = auth.fresh_commit();
        auth.acquire_fence(&file(1), id).unwrap();
        let mut intent = blank(id, second_target.clone());
        intent.holds = into.holds.clone();
        auth.submit(intent).unwrap();
        let effects = settle(&mut auth, id, Decision::Durable(second_target));
        assert_eq!(effects.held, into.holds.to_vec());
        assert_eq!(
            auth.trees().handoff(handoff).unwrap().dest_occ,
            Some(new.clone())
        );
        assert_eq!(
            auth.owner_of_occurrence(&new),
            OccurrenceOwner::Pending {
                handoff,
                assign,
                dest: file(1)
            }
        );
        assert_eq!(auth.owner_of_occurrence(&old), OccurrenceOwner::Unmanaged);
        assert_eq!(auth.owner_of_occurrence(&source), OccurrenceOwner::Durable);
    }

    #[test]
    fn a_durable_first_write_goes_stale_when_the_second_moves_the_occurrence() {
        let mut auth = OwnershipAuthority::new();
        let (_, handoff, assign) = open_handoff(&mut auth, file(1));
        let (first, t1) =
            stage(&mut auth, &file(1), hold(handoff, assign, nowhere(), &[0])).unwrap();
        settle(&mut auth, first, Decision::Durable(t1.clone()));
        let one = at(&t1, &[0], uuid(7));
        let (second, t2) = stage(
            &mut auth,
            &file(1),
            hold(handoff, assign, one.clone(), &[1]),
        )
        .unwrap();
        settle(&mut auth, second, Decision::Durable(t2.clone()));
        let two = at(&t2, &[1], uuid(7));
        assert_eq!(auth.owner_of_occurrence(&one), OccurrenceOwner::Stale);
        assert_eq!(
            auth.owner_of_occurrence(&two),
            OccurrenceOwner::Pending {
                handoff,
                assign,
                dest: file(1)
            }
        );
        assert_eq!(auth.trees().handoff(handoff).unwrap().dest_occ, Some(two));
    }
}
