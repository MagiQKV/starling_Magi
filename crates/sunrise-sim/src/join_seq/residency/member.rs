//! Identity metadata carried by a real non-list owner. Structural operations use
//! the same journal as joined storage; this object is not a lookup directory.
use super::{
    Binding, Change, Event, Identity, IdentityDetails, Journal, MembershipChange, Owner,
    PendingIdChange, Source,
    table::{Location, MembershipAddress, MembershipRecord, MembershipStorage},
};
use crate::join_seq::JoinSeq;
use std::num::NonZeroU32;

impl<T> Binding<T> {
    pub(in crate::join_seq) fn transition_entity(&self, entity: &T, change: PendingIdChange) {
        let (id, join) = self.read(entity);
        if id == 0 {
            self.pending_entity(entity, join, change);
        } else {
            self.identity_from(id, join, Some(entity), legacy_change(change));
        }
    }

    pub(in crate::join_seq) fn transition_entities(
        &self,
        entities: &[T],
        change: impl Fn() -> PendingIdChange,
    ) {
        for entity in entities {
            self.transition_entity(entity, change());
        }
    }

    pub(in crate::join_seq) fn retire_identity(&self, id: u32, join: JoinSeq) {
        if id == 0 {
            self.pending_membership(join, PendingIdChange::Remove);
        } else {
            self.identity(id, join, Change::Remove);
        }
    }
}

fn legacy_change(change: PendingIdChange) -> fn(Identity) -> Change {
    match change {
        PendingIdChange::Install => Change::Install,
        PendingIdChange::Remove => Change::Remove,
        PendingIdChange::Extract => Change::Extract,
        PendingIdChange::PutBack => Change::PutBack,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemberIdentity {
    id: Option<NonZeroU32>,
    source: Source,
    details: IdentityDetails,
}

impl MemberIdentity {
    fn assigned(self, join: JoinSeq) -> Option<Identity> {
        Some(Identity {
            id: self.id?,
            join,
            source: self.source,
            details: self.details,
        })
    }

    fn emit(self, journal: &Journal, owner: Owner, join: JoinSeq, change: PendingIdChange) {
        if let Some(assigned) = self.assigned(join) {
            journal.push(Event {
                owner,
                change: legacy_change(change)(assigned),
            });
        } else {
            let location = Location {
                owner,
                join,
                source: self.source,
            };
            let address = MembershipAddress::pending(location);
            journal.push_membership(match change {
                PendingIdChange::Install => {
                    MembershipChange::Install(MembershipRecord::bound(location, None, self.details))
                }
                PendingIdChange::Remove => MembershipChange::Remove(address),
                PendingIdChange::Extract => MembershipChange::Extract(address),
                PendingIdChange::PutBack => MembershipChange::PutBack(address, self.details),
            });
        }
    }
}

#[derive(Debug)]
pub struct Member {
    join: JoinSeq,
    binding: Option<(Journal, Owner, MemberIdentity)>,
}
impl Default for Member {
    fn default() -> Self {
        Self {
            join: JoinSeq::next(),
            binding: None,
        }
    }
}
impl Member {
    pub fn join(&self) -> JoinSeq {
        self.join
    }

    pub(super) fn assigned_binding(&self) -> Option<(&Journal, Owner, Identity)> {
        let (journal, owner, member) = self.binding.as_ref()?;
        Some((journal, *owner, member.assigned(self.join)?))
    }

    pub fn identity(&self) -> Option<Identity> {
        self.binding.as_ref()?.2.assigned(self.join)
    }

    pub fn location(&self) -> Option<Location> {
        let (_, owner, identity) = self.binding.as_ref()?;
        identity.id?;
        Some(Location {
            owner: *owner,
            join: self.join,
            source: identity.source,
        })
    }

    /// The exact binding, including an owner waiting for its runtime ID.
    pub fn membership_address(&self) -> Option<MembershipAddress> {
        let (_, owner, identity) = self.binding.as_ref()?;
        Some(MembershipAddress {
            location: Location {
                owner: *owner,
                join: self.join,
                source: identity.source,
            },
            id: identity.id,
            storage: MembershipStorage::Bound,
        })
    }

    /// Replace an actual identity (not a dimension transfer) with a fresh generation.
    pub fn renew(&mut self) {
        self.retire();
        self.join = JoinSeq::next();
    }

    /// Bind or transfer the owner's current identity. Rebinding an epoch or a
    /// temporary extraction restores membership through the ordinary INSTALL.
    pub fn bind(
        &mut self,
        journal: &Journal,
        owner: Owner,
        id: u32,
        source: Source,
        known_uuid: Option<[i32; 4]>,
    ) -> bool {
        let next = MemberIdentity {
            id: NonZeroU32::new(id),
            source,
            details: IdentityDetails {
                known_uuid,
                ..IdentityDetails::default()
            },
        };
        if self
            .binding
            .as_ref()
            .is_some_and(|(_, _, old)| old.id.is_some() && *old != next)
        {
            self.renew();
        }
        if let Some((bound, old_owner, old_identity)) = &self.binding
            && bound.same_epoch(journal)
            && *old_owner == owner
            && *old_identity == next
        {
            return false;
        }
        self.retire();
        next.emit(journal, owner, self.join, PendingIdChange::Install);
        self.binding = Some((journal.clone(), owner, next));
        next.id.is_some()
    }

    /// Rebind an owner whose payload is currently lent outside its slot.
    pub fn rebind(&mut self, journal: &Journal) {
        if let Some((_, owner, identity)) = self.binding.as_ref() {
            let (owner, identity) = (*owner, *identity);
            self.bind(
                journal,
                owner,
                identity.id.map_or(0, NonZeroU32::get),
                identity.source,
                identity.details.known_uuid,
            );
        }
    }

    pub fn extract(&self) {
        self.emit(PendingIdChange::Extract);
    }
    pub fn put_back(&self) {
        self.emit(PendingIdChange::PutBack);
    }
    pub fn retire(&mut self) {
        self.emit(PendingIdChange::Remove);
        self.binding = None;
    }
    fn emit(&self, change: PendingIdChange) {
        if let Some((journal, owner, identity)) = &self.binding {
            identity.emit(journal, *owner, self.join, change);
        }
    }
}
impl Drop for Member {
    fn drop(&mut self) {
        self.retire();
    }
}
