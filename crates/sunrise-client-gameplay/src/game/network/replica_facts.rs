use super::replicas::{ReplicaId, ReplicaRegistry};
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
use sunrise_sim::{
    fast_hash::FxHashMap,
    lan::view_transition::ViewRole,
    store::{
        classes_generated::kind_spec,
        entity_store::{FamilyBody, StoreView},
        key::EntityKey,
        occupant::ClientOccupant,
        riding_authority::{BodyAvailability, ControlFacts, Membership, MoveFacts, TickFacts},
    },
};

/// How a replica key proves admission in `ReplicaRegistry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReplicaWitness {
    Exact(ReplicaId),
    Wire(EntityId),
}

/// What only packets tell the resolvers about one replica; everything the store holds is read from it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EndpointFact {
    pub kind: EntityTypeKey,
    pub is_player: bool,
    pub is_mob: bool,
    pub saddled: bool,
    pub can_control_vehicle: bool,
    pub holding_carrot_on_a_stick: bool,
    pub holding_warped_fungus_on_a_stick: bool,
    pub wearing_body_armor: bool,
    pub on_still_timeout: bool,
}

impl EndpointFact {
    /// A non-player replica of `kind` with every control hint off.
    pub const fn new(kind: EntityTypeKey) -> Self {
        Self {
            kind,
            is_player: false,
            is_mob: false,
            saddled: false,
            can_control_vehicle: true,
            holding_carrot_on_a_stick: false,
            holding_warped_fungus_on_a_stick: false,
            wearing_body_armor: false,
            on_still_timeout: false,
        }
    }
}

/// Everything the resolvers ask of one replica: its packet hints and the live store row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReplicaFact {
    pub hints: EndpointFact,
    pub no_ai: bool,
    pub dead_or_dying: bool,
    pub membership: Membership,
    pub body: BodyAvailability,
    pub removed: bool,
    pub frozen: bool,
}

/// The per-replica facts behind `ReplicaFacts`; the registry's identity half holds none of them.
pub trait ReplicaFactSource {
    /// The registry witness proving `key` is admitted; `None` when unadmitted.
    fn witness(&self, key: EntityKey) -> Option<ReplicaWitness>;
    /// `None` for a key no replica holds now.
    fn resolve(&self, key: EntityKey) -> Option<ReplicaFact>;
}

/// A packet-fed table of endpoint hints keyed by replica storage key and bound to a registry witness.
#[derive(Default)]
pub struct EndpointFactTable {
    by_key: FxHashMap<EntityKey, (ReplicaWitness, EndpointFact)>, // LOOKUP
}

impl EndpointFactTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        replica: ReplicaId,
        key: EntityKey,
        fact: EndpointFact,
    ) -> Option<EndpointFact> {
        self.by_key
            .insert(key, (ReplicaWitness::Exact(replica), fact))
            .map(|(_, prev)| prev)
    }

    pub fn insert_wire(
        &mut self,
        wire: EntityId,
        key: EntityKey,
        fact: EndpointFact,
    ) -> Option<EndpointFact> {
        self.by_key
            .insert(key, (ReplicaWitness::Wire(wire), fact))
            .map(|(_, prev)| prev)
    }

    pub fn remove(&mut self, key: EntityKey) -> Option<EndpointFact> {
        self.by_key.remove(&key).map(|(_, prev)| prev)
    }

    pub fn get(&self, key: EntityKey) -> Option<&EndpointFact> {
        self.by_key.get(&key).map(|(_, fact)| fact)
    }

    pub fn get_mut(&mut self, key: EntityKey) -> Option<&mut EndpointFact> {
        self.by_key.get_mut(&key).map(|(_, fact)| fact)
    }

    pub fn clear(&mut self) {
        self.by_key.clear();
    }

    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    pub fn witness(&self, key: EntityKey) -> Option<ReplicaWitness> {
        self.by_key.get(&key).map(|&(witness, _)| witness)
    }
}

/// Reads replica facts directly from a client `StoreView` (`EntityBase` + `FamilyBody`).
pub struct ClientStoreFactSource<'a> {
    store: StoreView<'a, ClientOccupant>,
}

impl<'a> ClientStoreFactSource<'a> {
    pub const fn new(store: StoreView<'a, ClientOccupant>) -> Self {
        Self { store }
    }
}

impl ReplicaFactSource for ClientStoreFactSource<'_> {
    fn witness(&self, key: EntityKey) -> Option<ReplicaWitness> {
        self.store
            .base(key)
            .map(|base| ReplicaWitness::Wire(base.id))
    }

    fn resolve(&self, key: EntityKey) -> Option<ReplicaFact> {
        let base = self.store.base(key)?;
        let spec = kind_spec(base.kind);
        let body = self.store.body(key);
        let membership = if base.is_removed() {
            Membership::Gone
        } else if self.store.is_ticking(ClientOccupant(key)) {
            Membership::Ticking
        } else {
            Membership::Listed
        };
        Some(ReplicaFact {
            hints: EndpointFact {
                is_player: base.kind == vt::PLAYER,
                is_mob: spec.is_some_and(|s| s.traits.is_mob),
                ..EndpointFact::new(base.kind)
            },
            no_ai: body.is_some_and(FamilyBody::no_ai),
            dead_or_dying: body.is_some_and(FamilyBody::is_dead_or_dying),
            membership,
            body: BodyAvailability::Body,
            removed: base.is_removed(),
            frozen: false,
        })
    }
}

/// Packet hints overlaid on the live store row, the one source the client's resolvers read; a key with no store row is unadmitted.
pub struct LiveReplicaFactSource<'a> {
    store: StoreView<'a, ClientOccupant>,
    endpoints: &'a EndpointFactTable,
    frozen_ticks: bool,
}

impl<'a> LiveReplicaFactSource<'a> {
    pub const fn new(
        store: StoreView<'a, ClientOccupant>,
        endpoints: &'a EndpointFactTable,
        frozen_ticks: bool,
    ) -> Self {
        Self {
            store,
            endpoints,
            frozen_ticks,
        }
    }
}

impl ReplicaFactSource for LiveReplicaFactSource<'_> {
    fn witness(&self, key: EntityKey) -> Option<ReplicaWitness> {
        let in_store = ClientStoreFactSource::new(self.store).witness(key)?;
        Some(self.endpoints.witness(key).unwrap_or(in_store))
    }

    fn resolve(&self, key: EntityKey) -> Option<ReplicaFact> {
        let live = ClientStoreFactSource::new(self.store).resolve(key)?;
        let hints = self.endpoints.get(key).copied().unwrap_or(live.hints);
        Some(ReplicaFact {
            hints,
            frozen: self.frozen_ticks && !hints.is_player,
            ..live
        })
    }
}

/// The client's facts over one view role's registry; unadmitted keys always read as gone and removed.
pub struct ReplicaFacts<'a> {
    reg: &'a ReplicaRegistry,
    local: Option<EntityKey>,
    source: &'a dyn ReplicaFactSource,
}

impl<'a> ReplicaFacts<'a> {
    pub fn new(reg: &'a ReplicaRegistry, source: &'a dyn ReplicaFactSource) -> Self {
        Self {
            reg,
            local: reg.local().map(|(key, _)| key),
            source,
        }
    }

    fn check_admitted(&self, o: EntityKey, witness: ReplicaWitness) -> bool {
        match witness {
            ReplicaWitness::Exact(replica) => self.reg.resolve_exact(replica) == Some(o),
            ReplicaWitness::Wire(wire) => {
                self.reg
                    .mint_by_wire(wire)
                    .and_then(|replica| self.reg.resolve_exact(replica))
                    == Some(o)
            }
        }
    }

    pub fn is_admitted(&self, o: EntityKey) -> bool {
        self.source
            .witness(o)
            .is_some_and(|witness| self.check_admitted(o, witness))
    }

    pub fn is_admitted_occupant(&self, o: ClientOccupant) -> bool {
        self.is_admitted(o.key())
    }

    fn fact(&self, o: EntityKey) -> Option<ReplicaFact> {
        let witness = self.source.witness(o)?;
        if !self.check_admitted(o, witness) {
            return None;
        }
        self.source.resolve(o)
    }

    fn flag(&self, o: EntityKey, read: impl FnOnce(ReplicaFact) -> bool) -> bool {
        self.fact(o).is_some_and(read)
    }
}

impl ControlFacts<EntityKey> for ReplicaFacts<'_> {
    fn kind(&self, o: EntityKey) -> EntityTypeKey {
        self.fact(o)
            .expect("kind is asked only about a replica admitted in the registry")
            .hints
            .kind
    }

    fn is_player(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.is_player)
    }

    fn is_local_player(&self, o: EntityKey) -> bool {
        self.local == Some(o) && self.is_admitted(o)
    }

    fn is_mob(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.is_mob)
    }

    fn saddled(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.saddled)
    }

    fn no_ai(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.no_ai)
    }

    fn can_control_vehicle(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.can_control_vehicle)
    }

    fn holding_carrot_on_a_stick(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.holding_carrot_on_a_stick)
    }

    fn holding_warped_fungus_on_a_stick(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.holding_warped_fungus_on_a_stick)
    }

    fn wearing_body_armor(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.wearing_body_armor)
    }

    fn on_still_timeout(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.hints.on_still_timeout)
    }
}

impl MoveFacts<EntityKey> for ReplicaFacts<'_> {
    fn dead_or_dying(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.dead_or_dying)
    }
}

impl TickFacts<EntityKey> for ReplicaFacts<'_> {
    /// A viewed-level projection has no ticking set, so it never reports `Ticking`.
    fn membership(&self, o: EntityKey) -> Membership {
        match self.fact(o).map(|f| f.membership) {
            None => Membership::Gone,
            Some(Membership::Ticking) if matches!(self.reg.role(), ViewRole::Viewed(_)) => {
                Membership::Listed
            }
            Some(membership) => membership,
        }
    }

    fn body(&self, o: EntityKey) -> BodyAvailability {
        self.fact(o).map_or(BodyAvailability::Endpoint, |f| f.body)
    }

    fn removed(&self, o: EntityKey) -> bool {
        self.fact(o).is_none_or(|f| f.removed)
    }

    fn frozen(&self, o: EntityKey) -> bool {
        self.flag(o, |f| f.frozen)
    }
}

impl ControlFacts<ClientOccupant> for ReplicaFacts<'_> {
    fn kind(&self, o: ClientOccupant) -> EntityTypeKey {
        ControlFacts::<EntityKey>::kind(self, o.key())
    }

    fn is_player(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::is_player(self, o.key())
    }

    fn is_local_player(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::is_local_player(self, o.key())
    }

    fn is_mob(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::is_mob(self, o.key())
    }

    fn saddled(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::saddled(self, o.key())
    }

    fn no_ai(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::no_ai(self, o.key())
    }

    fn can_control_vehicle(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::can_control_vehicle(self, o.key())
    }

    fn holding_carrot_on_a_stick(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::holding_carrot_on_a_stick(self, o.key())
    }

    fn holding_warped_fungus_on_a_stick(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::holding_warped_fungus_on_a_stick(self, o.key())
    }

    fn wearing_body_armor(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::wearing_body_armor(self, o.key())
    }

    fn on_still_timeout(&self, o: ClientOccupant) -> bool {
        ControlFacts::<EntityKey>::on_still_timeout(self, o.key())
    }
}

impl MoveFacts<ClientOccupant> for ReplicaFacts<'_> {
    fn dead_or_dying(&self, o: ClientOccupant) -> bool {
        MoveFacts::<EntityKey>::dead_or_dying(self, o.key())
    }
}

impl TickFacts<ClientOccupant> for ReplicaFacts<'_> {
    fn membership(&self, o: ClientOccupant) -> Membership {
        TickFacts::<EntityKey>::membership(self, o.key())
    }

    fn body(&self, o: ClientOccupant) -> BodyAvailability {
        TickFacts::<EntityKey>::body(self, o.key())
    }

    fn removed(&self, o: ClientOccupant) -> bool {
        TickFacts::<EntityKey>::removed(self, o.key())
    }

    fn frozen(&self, o: ClientOccupant) -> bool {
        TickFacts::<EntityKey>::frozen(self, o.key())
    }
}
