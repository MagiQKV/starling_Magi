use super::*;
use crate::join_seq::{
    TEST_JOIN_ALLOCATIONS,
    residency::{EntitySubtype, PendingIdChange},
};
use sunrise_core::geometry::{Aabb, Vec3};

const HOME: DimensionKey = DimensionKey::OVERWORLD;
const AWAY: DimensionKey = DimensionKey::NETHER;

fn owner(kind: Kind) -> Owner {
    Owner {
        dimension: HOME,
        kind,
    }
}

fn location(kind: Kind, join: JoinSeq, source: Source) -> Location {
    Location {
        owner: owner(kind),
        join,
        source,
    }
}

fn address(owner: Owner, identity: Identity) -> MembershipAddress {
    MembershipAddress {
        location: Location {
            owner,
            join: identity.join,
            source: identity.source,
        },
        id: Some(identity.id),
        storage: MembershipStorage::Bound,
    }
}

fn emit(journal: &Journal, owner: Owner, change: Change) -> Event {
    let event = Event { owner, change };
    journal.push(event);
    event
}

#[test]
fn snapshots_keep_delayed_publication_and_the_legacy_observer_and_indexes_independent() {
    let journal = Journal::default();
    let observer = journal.observe_structural_events();
    let mut table = EntityTable::new(journal.clone());
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Projectile);
    let binding = journal.bind(owner, |value: &(u32, JoinSeq)| *value);
    let promoted = Identity::new(30, JoinSeq::next()).unwrap();
    let later = Identity::new(20, JoinSeq::next()).unwrap();
    let address = address(owner, promoted);
    let pending_address = MembershipAddress::pending(address.location);

    let initial_allocations = TEST_JOIN_ALLOCATIONS.get();
    binding.pending_membership(promoted.join, PendingIdChange::Install);
    let install = emit(&journal, owner, Change::Install(later));
    let view = table.membership_snapshot(HOME, &mut scratch);
    let record = view.by_owner_join(owner, promoted.join).unwrap();
    assert_eq!(record.id, None);
    assert_eq!(record.state, MembershipState::PendingId);
    assert_eq!(
        view.availability(pending_address, Some(pending_address)),
        Ok(MembershipAvailability::Present)
    );
    assert!(view.by_id(promoted.id).is_none());

    binding.pending_membership(promoted.join, PendingIdChange::Extract);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(pending_address, None),
        Ok(MembershipAvailability::Taken)
    );
    binding.pending_membership(promoted.join, PendingIdChange::PutBack);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(pending_address, None),
        Err(MembershipSourceError::Missing)
    );

    let mut pending = *table
        .membership_snapshot(HOME, &mut scratch)
        .get(pending_address)
        .unwrap();
    pending.policy.freeze_exempt = true;
    pending.qualifiers.provisional_admission = true;
    journal.push_membership(MembershipChange::Install(pending));
    binding.pending_membership(promoted.join, PendingIdChange::Extract);
    let uuid = [1, 2, 3, 4];
    journal.set_saved_uuid(HOME, promoted.id.get(), Some([7; 4]));
    let spawned = emit(&journal, owner, Change::Spawned(promoted));
    journal.set_saved_uuid(HOME, promoted.id.get(), Some(uuid));

    let mut ops = Vec::new();
    journal.copy_membership_ops_into(&mut ops);
    assert!(matches!(
        ops.as_slice(),
        [
            MembershipOp::Membership(MembershipChange::Install(_)),
            MembershipOp::Legacy(Event {
                change: Change::Install(_),
                ..
            }),
            MembershipOp::Membership(MembershipChange::Extract(_)),
            MembershipOp::Membership(MembershipChange::PutBack(_, _)),
            MembershipOp::Membership(MembershipChange::Install(_)),
            MembershipOp::Membership(MembershipChange::Extract(_)),
            MembershipOp::Legacy(Event {
                change: Change::Spawned(_),
                ..
            }),
        ]
    ));
    for _ in 0..2 {
        let view = table.membership_snapshot(HOME, &mut scratch);
        assert_eq!(view.records().count(), 2);
        assert!(view.get(pending_address).is_none());
        assert_eq!(
            view.by_id(promoted.id).unwrap().location.join,
            promoted.join
        );
        assert_eq!(
            view.by_owner_join(owner, promoted.join).unwrap().id,
            Some(promoted.id)
        );
        let promoted_record = view.get(address).unwrap();
        assert!(promoted_record.policy.freeze_exempt);
        assert!(promoted_record.qualifiers.provisional_admission);
        assert_eq!(
            view.availability(address, None),
            Ok(MembershipAvailability::Taken)
        );
        assert!(table.rows.is_empty());
        assert!(table.level_admissions.is_empty());
        assert!(!table.spatial.has_unfiled(HOME));
        assert_eq!(table.uuids.candidate(HOME, uuid, None), None);
        let mut copied = Vec::new();
        journal.copy_membership_ops_into(&mut copied);
        assert_eq!(copied, ops);
    }
    assert_eq!(TEST_JOIN_ALLOCATIONS.get(), initial_allocations);
    let mut seen = Vec::new();
    observer.drain_into(&mut seen);
    assert_eq!(seen, [install, spawned]);

    let first = table.level_entity_candidate_after(HOME, None);
    assert_eq!(first, Some((promoted.join, promoted.id)));
    let second = table.level_entity_candidate_after(HOME, first).unwrap();
    assert_eq!(second.1, later.id);
    assert_eq!(TEST_JOIN_ALLOCATIONS.get(), initial_allocations + 1);
    assert!(second.0 > later.join);
    assert_eq!(table.level_entity_candidate_after(HOME, Some(second)), None);
    assert_eq!(
        table.level_uuid_candidate(HOME, uuid, None),
        Some(promoted.id)
    );
    assert_eq!(table.resident_uuid(promoted.id.get()), Some(uuid));
    assert_eq!(
        table.unfiled_section_candidate_after(HOME, None),
        Some(later.id)
    );
    for id in [promoted.id, later.id] {
        table.file_section_member(id, [0.0; 3]);
    }
    assert_eq!(
        table.section_entry_order()(promoted.id.get()),
        Some(promoted.join)
    );
    let search = SectionSearch::new(Aabb::new(
        Vec3::new(-1.0, -1.0, -1.0),
        Vec3::new(20.0, 1.0, 1.0),
    ));
    let home_section = SectionKey::at([0.0; 3]);
    assert_eq!(
        table.level_section_candidate_after(HOME, search, None),
        Some((home_section, (promoted.join, promoted.id)))
    );
    table.entered_section(promoted.id.get(), [16.0, 0.0, 0.0]);
    assert!(table.section_entry_order()(promoted.id.get()).unwrap() > second.0);
    let candidate = table.level_section_candidate_after(HOME, search, None);
    assert_eq!(candidate, Some((home_section, second)));
    let next = table
        .level_section_candidate_after(HOME, search, candidate)
        .unwrap();
    assert_eq!(
        (next.0, next.1.1),
        (SectionKey::at([16.0, 0.0, 0.0]), promoted.id)
    );
    assert_eq!(table.level_entity_candidate_after(HOME, None), first);
    assert_eq!(
        table.entity_lookup(&HOME, promoted.id.get(), |at| {
            assert_eq!(at, address.location);
            Some(SourceEntity {
                id: promoted.id.get(),
                value: 42,
            })
        }),
        EntityLookup::Found {
            location: address.location,
            value: 42
        }
    );
    assert_eq!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .by_id(promoted.id)
            .unwrap()
            .address(),
        address
    );
    journal.copy_membership_ops_into(&mut ops);
    assert!(ops.is_empty());

    let remove = emit(&journal, owner, Change::Remove(promoted));
    assert!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .by_id(promoted.id)
            .is_none()
    );
    assert_eq!(table.level_uuid_candidate(HOME, uuid, None), None);
    seen.clear();
    observer.drain_into(&mut seen);
    assert_eq!(seen, [remove]);
}

#[test]
fn only_an_exact_physical_hit_outranks_nested_loan_markers() {
    let journal = Journal::default();
    let mut table = EntityTable::new(journal.clone());
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Mob);
    let first = Identity::new(8, JoinSeq::next()).unwrap();
    let fresh = Identity::new(9, JoinSeq::next()).unwrap();
    let taken = address(owner, first);
    let spawned = address(owner, fresh);
    emit(&journal, owner, Change::Install(first));
    emit(&journal, owner, Change::Lifted);
    emit(&journal, owner, Change::Lifted);
    emit(&journal, owner, Change::Extract(first));
    emit(&journal, owner, Change::Install(fresh));
    emit(&journal, owner, Change::Restored);

    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(taken, None),
        Ok(MembershipAvailability::Taken)
    );
    assert_eq!(
        view.get(taken)
            .unwrap()
            .state_at(MembershipAvailability::Taken),
        MembershipState::Loaned
    );
    assert!(
        view.get(taken)
            .unwrap()
            .effective_policy(MembershipAvailability::Taken)
            .ordered
    );
    assert_eq!(
        view.availability(spawned, Some(spawned)),
        Ok(MembershipAvailability::Present)
    );
    assert_eq!(
        view.availability(taken, Some(spawned)),
        Err(MembershipSourceError::Mismatch { observed: spawned })
    );

    table.drain();
    emit(&journal, owner, Change::Restored);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(taken, None),
        Ok(MembershipAvailability::Taken)
    );
    assert_eq!(
        view.availability(spawned, None),
        Err(MembershipSourceError::Missing)
    );
    emit(&journal, owner, Change::PutBack(first));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(taken, None),
        Err(MembershipSourceError::Missing)
    );
    assert_eq!(
        view.availability(taken, Some(taken)),
        Ok(MembershipAvailability::Present)
    );
}

#[test]
fn scoped_exceptional_ownership_and_exact_retirement_survive_transfer_and_reset() {
    let mut table = EntityTable::new(Journal::default());
    let old_epoch = table.producer();
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Boat);
    let id = NonZeroU32::new(7).unwrap();
    let unjoined = Location {
        owner,
        join: JoinSeq::UNJOINED,
        source: Source::Ordinary,
    };
    let retained = MembershipRecord::retained(
        unjoined,
        id,
        IdentityDetails::default(),
        RetainedReason::RefusedAdmission,
    );
    old_epoch.push_membership(MembershipChange::Install(retained));
    let view = table.membership_snapshot(HOME, &mut scratch);
    let held = view.by_id(id).unwrap();
    assert_eq!(
        held.state,
        MembershipState::Retained(RetainedReason::RefusedAdmission)
    );
    assert_eq!(held.policy.save, SaveRoute::Conditional);
    assert!(!held.policy.ordered);
    assert!(view.by_owner_join(owner, JoinSeq::UNJOINED).is_none());
    assert_eq!(
        view.availability(retained.address(), None),
        Ok(MembershipAvailability::MetadataOnly)
    );

    let removed = MembershipRecord::retained(
        unjoined,
        id,
        IdentityDetails::default(),
        RetainedReason::RemovedVehicle,
    );
    old_epoch.push_membership(MembershipChange::Install(removed));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert!(view.by_id(id).is_none());
    assert!(view.get(retained.address()).is_some());
    assert_eq!(
        view.get(removed.address()).unwrap().policy.save,
        SaveRoute::None
    );
    old_epoch.push_membership(MembershipChange::Remove(removed.address()));

    let departed = Identity::new(7, JoinSeq::next()).unwrap();
    let from = address(owner, departed);
    let other = Owner {
        dimension: AWAY,
        ..owner
    };
    let to = address(other, departed);
    let transit = MembershipRecord::transferred(
        from.location,
        id,
        IdentityDetails::default(),
        Some(to.location),
    );
    old_epoch.push_membership(MembershipChange::Remove(retained.address()));
    emit(&old_epoch, owner, Change::Install(departed));
    let detached = MembershipRecord::retained(
        from.location,
        id,
        IdentityDetails::default(),
        RetainedReason::DetachedNaturalCandidate,
    );
    old_epoch.push_membership(MembershipChange::Install(detached));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(view.by_id(id).unwrap().address(), from);
    assert_eq!(
        view.get(detached.address()).unwrap().policy,
        MembershipPolicy::default()
    );
    old_epoch.push_membership(MembershipChange::Remove(detached.address()));
    assert!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .get(from)
            .is_some()
    );

    emit(&old_epoch, owner, Change::Remove(departed));
    old_epoch.push_membership(MembershipChange::Install(transit));
    emit(&old_epoch, other, Change::Install(departed));
    emit(&old_epoch, owner, Change::Remove(departed));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.by_id(id).unwrap().state,
        MembershipState::Transferred {
            destination: Some(to.location)
        }
    );
    assert!(view.get(from).is_none());
    assert_eq!(
        table
            .membership_snapshot(AWAY, &mut scratch)
            .by_id(id)
            .unwrap()
            .address(),
        to
    );

    table.drain();
    old_epoch.push_membership(MembershipChange::Remove(transit.address()));
    assert!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .by_id(id)
            .is_none()
    );
    table.reset();
    assert!(
        table
            .membership_snapshot(AWAY, &mut scratch)
            .by_id(id)
            .is_none()
    );

    let fresh_epoch = table.producer();
    fresh_epoch.push_membership(MembershipChange::Install(retained));
    old_epoch.push_membership(MembershipChange::Remove(retained.address()));
    old_epoch.push_membership(MembershipChange::Install(transit));
    emit(&old_epoch, other, Change::Install(departed));
    let mut stale_ops = Vec::new();
    old_epoch.copy_membership_ops_into(&mut stale_ops);
    assert!(stale_ops.is_empty());

    assert_eq!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .by_id(id)
            .unwrap()
            .address(),
        retained.address()
    );
    assert!(
        table
            .membership_snapshot(AWAY, &mut scratch)
            .by_id(id)
            .is_none()
    );
}

#[test]
fn stale_pending_source_changes_cannot_touch_the_new_binding() {
    let journal = Journal::default();
    let mut table = EntityTable::new(journal.clone());
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Hook);
    let join = JoinSeq::next();
    let mut binding = journal.bind(owner, |value: &(u32, JoinSeq)| *value);
    binding.source(Source::Hook { caster: None });
    binding.pending_membership(join, PendingIdChange::Install);
    let stale = binding.clone();
    binding.source(Source::Hook { caster: Some(3) });
    binding.pending_membership(join, PendingIdChange::Install);
    stale.pending_membership(join, PendingIdChange::PutBack);
    stale.pending_membership(join, PendingIdChange::Extract);
    let legacy = Identity::new(8, join)
        .unwrap()
        .at_source(Source::Hook { caster: None });
    emit(&journal, owner, Change::PutBack(legacy));
    stale.pending_membership(join, PendingIdChange::Remove);

    let view = table.membership_snapshot(HOME, &mut scratch);
    let member = view.by_owner_join(owner, join).unwrap();
    assert_eq!(member.location.source, Source::Hook { caster: Some(3) });
    assert_eq!(
        view.availability(member.address(), None),
        Err(MembershipSourceError::Missing)
    );

    binding.pending_membership(join, PendingIdChange::Remove);
    table.drain();
    assert_eq!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .records()
            .count(),
        0
    );
    assert_eq!(table.admitted_metadata().count(), 1);
    assert!(
        table
            .membership_snapshot(HOME, &mut scratch)
            .by_id(legacy.id)
            .is_none()
    );
}

#[test]
fn dragon_parts_share_one_join_with_independent_bounded_offsets() {
    let journal = Journal::default();
    let mut table = EntityTable::new(journal.clone());
    let mut scratch = MembershipSnapshot::default();
    let root = Identity::new(40, JoinSeq::next()).unwrap();
    emit(&journal, owner(Kind::Dragon), Change::Install(root));
    let parts = owner(Kind::DragonPart);
    for offset in 0..8 {
        let part = Identity::new(41 + u32::from(offset), root.join)
            .unwrap()
            .at_source(Source::DragonPart(offset));
        emit(&journal, parts, Change::Install(part));
    }
    emit(&journal, owner(Kind::Dragon), Change::Lifted);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(view.records().count(), 9);
    assert!(view.by_owner_join(parts, root.join).is_none());
    assert!(view.by_part(parts, root.join, 8).is_none());
    for offset in 0..8 {
        let part = view.by_part(parts, root.join, offset).unwrap();
        assert_eq!(part.id.unwrap().get(), 41 + u32::from(offset));
        assert_eq!(view.by_id(part.id.unwrap()), Some(part));
        assert_eq!(
            view.availability(part.address(), None),
            Ok(MembershipAvailability::Taken)
        );
        assert_eq!(
            view.availability(part.address(), Some(part.address())),
            Ok(MembershipAvailability::MetadataOnly)
        );
        assert_eq!(
            part.state_at(MembershipAvailability::Taken),
            MembershipState::Auxiliary
        );
        assert_eq!(part.policy.directory, DirectoryRoute::Part);
        assert!(!part.policy.ordered);
    }
    let old = Identity::new(41, root.join)
        .unwrap()
        .at_source(Source::DragonPart(0));
    let replacement = Identity::new(90, root.join)
        .unwrap()
        .at_source(Source::DragonPart(0));
    let invalid = Identity::new(99, root.join)
        .unwrap()
        .at_source(Source::DragonPart(8));
    emit(&journal, parts, Change::Install(replacement));
    emit(&journal, parts, Change::Remove(old));
    emit(&journal, parts, Change::Install(invalid));
    emit(&journal, owner(Kind::Dragon), Change::Restored);
    let view = table.membership_snapshot(HOME, &mut scratch);
    let part = view.by_part(parts, root.join, 0).unwrap();
    assert_eq!(part.id, Some(replacement.id));
    assert_eq!(
        view.availability(part.address(), None),
        Err(MembershipSourceError::Missing)
    );
    assert!(view.by_id(old.id).is_none());
    assert!(view.by_id(invalid.id).is_none());
    assert_eq!(collect_level_entities(&mut table, HOME), [40]);
}

#[test]
fn effective_routes_keep_capabilities_and_visibility_separate() {
    let id = NonZeroU32::new(22);
    let join = JoinSeq::next();
    let present = MembershipAvailability::Present;
    for (kind, turn, save, has_hooks) in [
        (Kind::Knot, TurnRoute::None, SaveRoute::None, false),
        (Kind::Bolt, TurnRoute::Simulated, SaveRoute::None, false),
        (
            Kind::Spawner,
            TurnRoute::Simulated,
            SaveRoute::Always,
            false,
        ),
        (
            Kind::Projectile,
            TurnRoute::Simulated,
            SaveRoute::Conditional,
            true,
        ),
        (Kind::Fangs, TurnRoute::Simulated, SaveRoute::Always, false),
        (
            Kind::Cloud,
            TurnRoute::Simulated,
            SaveRoute::Conditional,
            false,
        ),
        (
            Kind::Other,
            TurnRoute::ListenerOnly,
            SaveRoute::Always,
            true,
        ),
        (
            Kind::General,
            TurnRoute::Simulated,
            SaveRoute::Conditional,
            true,
        ),
    ] {
        let record = MembershipRecord::bound(
            location(kind, join, Source::Ordinary),
            id,
            IdentityDetails::default(),
        );
        let routes = record.effective_policy(present);
        assert_eq!(routes.directory, DirectoryRoute::Ordinary);
        assert!(routes.ordered && routes.pairing);
        assert_eq!((routes.turn, routes.save), (turn, save));
        assert_eq!(
            (routes.join_hook, routes.leave_hook),
            (has_hooks, has_hooks)
        );
    }
    let mut actor = MembershipRecord::bound(
        location(Kind::Player, join, Source::Guest(2)),
        id,
        IdentityDetails::default(),
    );
    let network = GuestMembership {
        kind: GuestKind::Network,
        placed: true,
        held: false,
        respawning: false,
        released: false,
    };
    for (guest, directory, ordered, turn, save, pairing) in [
        (
            network,
            DirectoryRoute::Actor,
            true,
            TurnRoute::Actor,
            SaveRoute::Actor,
            true,
        ),
        (
            GuestMembership {
                kind: GuestKind::Fake,
                ..network
            },
            DirectoryRoute::Actor,
            true,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
        (
            GuestMembership {
                placed: false,
                held: true,
                ..network
            },
            DirectoryRoute::Actor,
            false,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
        (
            GuestMembership {
                held: true,
                ..network
            },
            DirectoryRoute::Actor,
            false,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
        (
            GuestMembership {
                placed: false,
                ..network
            },
            DirectoryRoute::Actor,
            false,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
        (
            GuestMembership {
                respawning: true,
                ..network
            },
            DirectoryRoute::None,
            false,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
        (
            GuestMembership {
                released: true,
                ..network
            },
            DirectoryRoute::None,
            false,
            TurnRoute::None,
            SaveRoute::None,
            false,
        ),
    ] {
        actor.qualifiers.guest = Some(guest);
        let policy = actor.effective_policy(present);
        assert_eq!(
            policy,
            MembershipPolicy {
                directory,
                ordered,
                turn,
                save,
                pairing,
                always_ticking: turn == TurnRoute::Actor,
                freeze_exempt: turn == TurnRoute::Actor,
                ..MembershipPolicy::default()
            }
        );
    }
    let local = MembershipRecord::bound(
        location(Kind::Player, join, Source::LocalPlayer),
        id,
        IdentityDetails::default(),
    );
    let actor_routes = MembershipPolicy {
        directory: DirectoryRoute::Actor,
        ordered: true,
        turn: TurnRoute::Actor,
        save: SaveRoute::Actor,
        always_ticking: true,
        freeze_exempt: true,
        ..MembershipPolicy::default()
    };
    assert_eq!(local.effective_policy(present), actor_routes);
    assert_eq!(
        local.effective_policy(MembershipAvailability::Taken),
        MembershipPolicy {
            directory: DirectoryRoute::Actor,
            ordered: true,
            ..MembershipPolicy::default()
        }
    );
    let pending = MembershipRecord::bound(
        location(Kind::Projectile, join, Source::Ordinary),
        None,
        IdentityDetails::default(),
    );
    assert_eq!(
        pending.effective_policy(present),
        MembershipPolicy {
            ordered: true,
            turn: TurnRoute::Simulated,
            save: SaveRoute::Conditional,
            ..MembershipPolicy::default()
        }
    );
    let resident = MembershipRecord::bound(pending.location, id, IdentityDetails::default());
    assert_eq!(
        resident.effective_policy(MembershipAvailability::Taken),
        MembershipPolicy {
            directory: DirectoryRoute::Ordinary,
            ordered: true,
            ..MembershipPolicy::default()
        }
    );
    let hook = MembershipRecord::bound(
        location(Kind::Hook, join, Source::Hook { caster: Some(2) }),
        id,
        IdentityDetails::default(),
    );
    let policy = hook.effective_policy(present);
    assert_eq!(policy.turn, TurnRoute::Actor);
    assert!(!policy.always_ticking && !policy.freeze_exempt);
    assert_eq!(
        hook.state_at(MembershipAvailability::Taken),
        MembershipState::ActorOwned
    );
    let mut resident = MembershipRecord::bound(
        location(Kind::Boat, join, Source::Ordinary),
        id,
        IdentityDetails::default(),
    );
    let qualifiers: [fn(&mut MembershipQualifiers); 5] = [
        |q: &mut MembershipQualifiers| q.mob_removed = true,
        |q: &mut MembershipQualifiers| q.level_removal = true,
        |q: &mut MembershipQualifiers| q.destroying_vehicle = true,
        |q: &mut MembershipQualifiers| q.transaction_removal = true,
        |q: &mut MembershipQualifiers| q.provisional_admission = true,
    ];
    for qualify in qualifiers {
        resident.qualifiers = MembershipQualifiers::default();
        qualify(&mut resident.qualifiers);
        assert!(!resident.effective_policy(present).ordered);
        assert_eq!(
            resident.effective_policy(present).directory,
            DirectoryRoute::Ordinary
        );
    }
}

#[test]
fn body_backed_pending_returns_publish_fresh_bindings_and_preserve_existing_metadata() {
    let mut table = EntityTable::new(Journal::default());
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Spawner);
    let entity = (0, JoinSeq::next(), [6, 7, 8, 9]);
    let details = IdentityDetails {
        known_uuid: Some(entity.2),
        subtype: EntitySubtype::Merchant,
    };
    table.reset();
    let journal = table.producer();
    let mut binding = journal.bind(owner, |value: &(u32, JoinSeq, [i32; 4])| (value.0, value.1));
    binding.known_uuid(Some(|value| Some(value.2)));
    binding.subtype(|_| EntitySubtype::Merchant);
    binding.pending_entity(&entity, entity.1, PendingIdChange::Install);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(view.dimension(), Some(HOME));
    assert_eq!(
        view.by_owner_join(owner, entity.1).unwrap().details,
        details
    );

    binding.pending_membership(entity.1, PendingIdChange::Remove);
    binding.pending_entity(&entity, entity.1, PendingIdChange::PutBack);
    let view = table.membership_snapshot(HOME, &mut scratch);
    let mut member = *view.by_owner_join(owner, entity.1).unwrap();
    assert_eq!(member.details, details);
    assert_eq!(member.state, MembershipState::PendingId);
    member.qualifiers.level_removal = true;
    journal.push_membership(MembershipChange::Install(member));
    binding.pending_membership(entity.1, PendingIdChange::Extract);
    let changed = (entity.0, entity.1, [1; 4]);
    binding.pending_entity(&changed, entity.1, PendingIdChange::PutBack);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(view.get(member.address()), Some(&member));
    assert_eq!(
        view.availability(member.address(), None),
        Err(MembershipSourceError::Missing)
    );
}

#[test]
fn nested_extractions_and_redundant_closes_expire_without_corrupting_next_loans() {
    let mut table = EntityTable::new(Journal::default());
    let journal = table.producer();
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Mob);
    let identity = Identity::new(8, JoinSeq::next()).unwrap();
    let member = address(owner, identity);
    emit(&journal, owner, Change::Install(identity));
    emit(&journal, owner, Change::Extract(identity));
    emit(&journal, owner, Change::Extract(identity));
    emit(&journal, owner, Change::PutBack(identity));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(member, None),
        Ok(MembershipAvailability::Taken)
    );
    for _ in 0..2 {
        emit(&journal, owner, Change::PutBack(identity));
        emit(&journal, owner, Change::Restored);
    }
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(member, None),
        Err(MembershipSourceError::Missing)
    );
    emit(&journal, owner, Change::Lifted);
    emit(&journal, owner, Change::Extract(identity));
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(member, None),
        Ok(MembershipAvailability::Taken)
    );
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| table.end_tick()));
    if cfg!(debug_assertions) {
        assert!(ended.is_err());
    } else {
        assert_eq!(
            ended.unwrap(),
            Err(UnbalancedPass {
                extractions: 1,
                lifts: 1
            })
        );
    }
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert_eq!(
        view.availability(member, None),
        Err(MembershipSourceError::Missing)
    );
    table.end_tick().unwrap();
}

#[test]
#[cfg(debug_assertions)]
fn a_drain_unwind_discards_the_unconsumed_batch_and_allows_the_next_drain() {
    let mut table = EntityTable::new(Journal::default());
    let journal = table.producer();
    let mut scratch = MembershipSnapshot::default();
    let owner = owner(Kind::Mob);
    let original = Identity::new(4, JoinSeq::next()).unwrap();
    let duplicate = Identity::new(4, JoinSeq::next()).unwrap();
    let discarded = Identity::new(5, JoinSeq::next()).unwrap();
    emit(&journal, owner, Change::Install(original));
    emit(&journal, owner, Change::Install(duplicate));
    emit(&journal, owner, Change::Install(discarded));
    let pending = MembershipRecord::bound(
        address(owner, discarded).location,
        None,
        IdentityDetails::default(),
    );
    journal.push_membership(MembershipChange::Install(pending));
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| table.drain())).is_err());
    assert!(table.pending.is_empty());

    let next = Identity::new(6, JoinSeq::next()).unwrap();
    emit(&journal, owner, Change::Install(next));
    assert_eq!(collect_level_entities(&mut table, HOME), [4, 6]);
    let view = table.membership_snapshot(HOME, &mut scratch);
    assert!(view.by_id(discarded.id).is_none());
    assert!(view.get(pending.address()).is_none());
    assert_eq!(view.by_id(next.id).unwrap().location.join, next.join);
}
