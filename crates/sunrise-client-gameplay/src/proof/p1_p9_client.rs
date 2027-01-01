//! P1 replica registries across view transitions and P9 client authority over admitted replica facts.
#[cfg(test)]
mod tests {
    use super::super::replica_facts::{
        ClientStoreFactSource, EndpointFact, EndpointFactTable, LiveReplicaFactSource, ReplicaFacts,
    };
    use super::super::replicas::{ReplicaRegistry, ReplicaSerials, TransitionRefused};
    use mod_api::__private::entity_types as vt;
    use mod_api::{EntityId, EntityTypeKey, ReplicaSerial};
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_sim::lan::view_transition::{
        InvalidTransition, RoleBinding, RoleSet, ViewEpoch, ViewRole, ViewTransition,
    };
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason};
    use sunrise_sim::store::classes_generated::{LivingEntityC, kind_spec};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::entity_store::{EntityStore, FamilyBody};
    use sunrise_sim::store::key::EntityKey;
    use sunrise_sim::store::level_lifetime::LevelLives;
    use sunrise_sim::store::occupant::ClientOccupant;
    use sunrise_sim::store::riding::{RideRules, RidingGraph};
    use sunrise_sim::store::riding_authority::{
        ControlFacts, Membership, MoveFacts, MoveSim, Side, TickEligibility, TickFacts,
        can_simulate_movement, client_tick, controlled_root, controlling,
        direct_controlled_vehicle, is_client_authoritative, is_local_client_authoritative,
        move_sim,
    };
    use sunrise_sim::store::synced::types::Changed;

    type Store = EntityStore<ClientOccupant>;

    fn key(slot: u32) -> EntityKey {
        EntityKey::from_parts(slot, 1)
    }

    fn wire(raw: u32) -> EntityId {
        EntityId::new(raw).unwrap()
    }

    fn binding(role: ViewRole, epoch: u64, level: LevelKey) -> RoleBinding {
        RoleBinding {
            role,
            epoch: ViewEpoch::new(epoch),
            level,
        }
    }

    fn active_binding() -> RoleBinding {
        binding(ViewRole::Active, 1, LevelKey::OVERWORLD)
    }

    struct Client;

    impl RideRules<EntityKey> for Client {
        fn side(&self) -> Side {
            Side::Client
        }

        fn is_player(&self, _o: EntityKey) -> bool {
            false
        }

        fn same_level(&self, _rider: EntityKey, _vehicle: EntityKey) -> bool {
            true
        }

        fn accepts_passengers(&self, _vehicle: EntityKey) -> bool {
            true
        }

        fn can_ride(&self, _rider: EntityKey, _vehicle: EntityKey) -> bool {
            true
        }

        fn can_add_passenger(
            &self,
            _graph: &RidingGraph<EntityKey>,
            _vehicle: EntityKey,
            _rider: EntityKey,
        ) -> bool {
            true
        }
    }

    fn seat(graph: &mut RidingGraph<EntityKey>, rider: EntityKey, vehicle: EntityKey) {
        graph.start_riding(rider, vehicle, true, &Client).unwrap();
    }

    fn player() -> EndpointFact {
        EndpointFact {
            is_player: true,
            ..EndpointFact::new(vt::PLAYER)
        }
    }

    fn mob(kind: EntityTypeKey) -> EndpointFact {
        EndpointFact {
            is_mob: true,
            ..EndpointFact::new(kind)
        }
    }

    struct Replicas {
        serials: ReplicaSerials,
        registry: ReplicaRegistry,
        table: EndpointFactTable,
        store: Store,
    }

    impl Replicas {
        fn new() -> Self {
            Self {
                serials: ReplicaSerials::default(),
                registry: ReplicaRegistry::new(active_binding()),
                table: EndpointFactTable::new(),
                store: Store::new(LevelLives::default().open(LevelKey::OVERWORLD)),
            }
        }

        fn source(&self) -> LiveReplicaFactSource<'_> {
            LiveReplicaFactSource::new(self.store.view(), &self.table, false)
        }

        fn admit(&mut self, slot: u32, fact: EndpointFact) -> EntityKey {
            let replica_key = spawn_replica(&mut self.store, slot, fact.kind, false);
            let (id, retired) = self
                .registry
                .attach(&mut self.serials, wire(slot), replica_key);
            assert_eq!(retired, None);
            assert!(self.table.insert(id, replica_key, fact).is_none());
            replica_key
        }

        fn admit_local(&mut self, slot: u32, fact: EndpointFact) -> EntityKey {
            let replica_key = spawn_replica(&mut self.store, slot, fact.kind, false);
            let (id, retired) =
                self.registry
                    .respawn_local(&mut self.serials, wire(slot), replica_key);
            assert_eq!(retired, None);
            assert!(self.table.insert(id, replica_key, fact).is_none());
            replica_key
        }
    }

    #[test]
    fn a_swap_derives_client_retirement_and_server_resend_from_the_one_transition() {
        let mut serials = ReplicaSerials::default();
        let far_binding = binding(ViewRole::Viewed(1), 1, LevelKey::END);
        let mut active = ReplicaRegistry::new(active_binding());
        let mut near = ReplicaRegistry::new(binding(ViewRole::Viewed(0), 1, LevelKey::NETHER));
        let mut far = ReplicaRegistry::new(far_binding);
        let (a, _) = active.attach(&mut serials, wire(1), key(1));
        let (n, _) = near.attach(&mut serials, wire(2), key(2));
        let (f, _) = far.attach(&mut serials, wire(3), key(3));
        assert_eq!(a.serial, ReplicaSerial::FIRST);
        assert_eq!(active.resolve_exact(a), Some(key(1)));
        let to_active = binding(ViewRole::Active, 2, LevelKey::NETHER);
        let to_near = binding(ViewRole::Viewed(0), 2, LevelKey::OVERWORLD);
        let swap = ViewTransition::Swap {
            a: to_active,
            b: to_near,
        };
        assert_eq!(swap.validate(), Ok(()));
        let retired = swap.client_retirement_scope();
        assert_eq!(
            retired,
            RoleSet::of(&[ViewRole::Active, ViewRole::Viewed(0)])
        );
        assert!(!retired.contains(ViewRole::Viewed(1)));
        let resend = swap.server_resend_scope();
        assert_eq!(resend.as_slice(), [to_active, to_near]);
        assert!(resend.iter().all(|b| b.role != ViewRole::Viewed(1)));
        let resent = RoleSet::of(&resend.iter().map(|b| b.role).collect::<Vec<_>>());
        assert_eq!(resent, retired);
        assert_eq!(active.apply(&swap), Ok(true));
        assert_eq!(near.apply(&swap), Ok(true));
        assert_eq!(far.apply(&swap), Ok(false));
        assert_eq!(active.binding(), to_active);
        assert_eq!(near.binding(), to_near);
        assert_eq!(far.binding(), far_binding);
        assert!(active.is_empty() && near.is_empty());
        assert_eq!(
            (active.resolve_exact(a), near.resolve_exact(n)),
            (None, None)
        );
        assert_eq!(far.resolve_exact(f), Some(key(3)));
        assert_eq!((far.mint_by_wire(wire(3)), far.len()), (Some(f), 1));
        let (a2, retired) = active.attach(&mut serials, wire(1), key(1));
        assert_eq!(retired, None);
        let (n2, _) = near.attach(&mut serials, wire(2), key(2));
        for fresh in [a2, n2] {
            assert!(![a.serial, n.serial, f.serial].contains(&fresh.serial));
        }
        assert_eq!(
            (active.resolve_exact(a), active.resolve_exact(a2)),
            (None, Some(key(1)))
        );
        assert_eq!(far.mint_by_wire(wire(3)), Some(f));
    }

    #[test]
    fn a_reset_retires_its_exact_set_resends_its_exact_bindings_and_refuses_a_stale_epoch() {
        let mut serials = ReplicaSerials::default();
        let near_binding = binding(ViewRole::Viewed(0), 1, LevelKey::NETHER);
        let mut registries = [
            ReplicaRegistry::new(active_binding()),
            ReplicaRegistry::new(near_binding),
            ReplicaRegistry::new(binding(ViewRole::Viewed(1), 1, LevelKey::END)),
        ];
        let mut seen = Vec::new();
        let mut handles = Vec::new();
        for (index, registry) in registries.iter_mut().enumerate() {
            let slot = index as u32 + 1;
            let (id, _) = registry.attach(&mut serials, wire(slot), key(slot));
            seen.push(id.serial);
            handles.push(id);
        }
        let (local, _) = registries[0].respawn_local(&mut serials, wire(9), key(9));
        seen.push(local.serial);
        let reopen_active = binding(ViewRole::Active, 2, LevelKey::OVERWORLD);
        let reset = ViewTransition::Reset {
            retire: RoleSet::of(&[ViewRole::Active, ViewRole::Viewed(0)]),
            reopen: std::iter::once(reopen_active).collect(),
        };
        assert_eq!(reset.validate(), Ok(()));
        assert_eq!(
            reset.client_retirement_scope(),
            RoleSet::of(&[ViewRole::Active, ViewRole::Viewed(0)])
        );
        assert_eq!(reset.server_resend_scope().as_slice(), [reopen_active]);
        assert_eq!(reset.binding_for(ViewRole::Active), Some(reopen_active));
        assert_eq!(reset.binding_for(ViewRole::Viewed(0)), None);
        assert!(reset.retires(ViewRole::Viewed(0)) && !reset.retires(ViewRole::Viewed(1)));
        assert_eq!(registries[0].apply(&reset), Ok(true));
        assert_eq!(registries[1].apply(&reset), Ok(true));
        assert_eq!(registries[2].apply(&reset), Ok(false));
        assert_eq!(registries[0].binding(), reopen_active);
        assert_eq!(registries[1].binding(), near_binding);
        assert!(registries[0].is_empty() && registries[1].is_empty());
        assert_eq!(registries[0].local(), None);
        for (registry, id) in registries.iter().zip(&handles).take(2) {
            assert_eq!(registry.resolve_exact(*id), None);
        }
        assert_eq!(registries[2].resolve_exact(handles[2]), Some(key(3)));
        let (again, retired) = registries[1].attach(&mut serials, wire(2), key(2));
        assert_eq!(retired, None);
        assert!(!seen.contains(&again.serial));
        assert_eq!(registries[1].resolve_exact(handles[1]), None);
        let (kept, _) = registries[0].attach(&mut serials, wire(1), key(1));
        let held_epoch = ViewEpoch::new(2);
        for incoming in [2, 1] {
            let stale = ViewTransition::ReplaceSingle(binding(
                ViewRole::Active,
                incoming,
                LevelKey::NETHER,
            ));
            assert_eq!(
                registries[0].apply(&stale),
                Err(TransitionRefused::Stale {
                    role: ViewRole::Active,
                    held: held_epoch,
                    incoming: ViewEpoch::new(incoming),
                })
            );
        }
        assert_eq!(registries[0].resolve_exact(kept), Some(key(1)));
        assert_eq!(registries[0].binding(), reopen_active);
        let unretired = ViewTransition::Reset {
            retire: RoleSet::of(&[ViewRole::Active]),
            reopen: std::iter::once(binding(ViewRole::Viewed(0), 3, LevelKey::OVERWORLD)).collect(),
        };
        assert_eq!(
            registries[1].apply(&unretired),
            Err(TransitionRefused::Invalid(
                InvalidTransition::ReopenNotRetired(ViewRole::Viewed(0))
            ))
        );
        let newer = binding(ViewRole::Active, 3, LevelKey::NETHER);
        assert_eq!(
            registries[0].apply(&ViewTransition::ReplaceSingle(newer)),
            Ok(true)
        );
        assert_eq!(registries[0].binding(), newer);
        assert_eq!(registries[0].resolve_exact(kept), None);
    }

    #[test]
    fn a_replace_single_rebuilds_only_its_own_role() {
        let mut serials = ReplicaSerials::default();
        let mut near = ReplicaRegistry::new(binding(ViewRole::Viewed(0), 1, LevelKey::NETHER));
        let mut far = ReplicaRegistry::new(binding(ViewRole::Viewed(1), 1, LevelKey::END));
        let (n, _) = near.attach(&mut serials, wire(2), key(2));
        let (f, _) = far.attach(&mut serials, wire(3), key(3));
        let incoming = binding(ViewRole::Viewed(1), 2, LevelKey::NETHER);
        let replace = ViewTransition::ReplaceSingle(incoming);
        assert_eq!(
            replace.client_retirement_scope(),
            RoleSet::of(&[ViewRole::Viewed(1)])
        );
        assert_eq!(replace.server_resend_scope().as_slice(), [incoming]);
        assert_eq!(near.apply(&replace), Ok(false));
        assert_eq!(near.resolve_exact(n), Some(key(2)));
        assert_eq!(far.apply(&replace), Ok(true));
        assert_eq!(far.binding(), incoming);
        assert_eq!(far.resolve_exact(f), None);
    }

    #[test]
    fn a_respawn_retires_the_previous_local_replica_and_mints_a_new_serial() {
        let mut serials = ReplicaSerials::default();
        let mut registry = ReplicaRegistry::new(active_binding());
        let (first, none) = registry.respawn_local(&mut serials, wire(1), key(1));
        assert_eq!(none, None);
        let (second, retired) = registry.respawn_local(&mut serials, wire(1), key(2));
        assert_eq!(retired, Some(first));
        assert_ne!(second.serial, first.serial);
        assert_eq!(registry.local(), Some((key(2), second.serial)));
        assert_eq!(
            (
                registry.resolve_exact(first),
                registry.resolve_exact(second)
            ),
            (None, Some(key(2)))
        );
        assert_eq!(registry.detach(wire(1)), Some(second));
        assert!(registry.is_empty());
    }

    #[test]
    fn a_local_player_seated_before_any_body_exists_ticks_as_a_passenger() {
        let mut world = Replicas::new();
        let me = world.admit_local(1, player());
        let boat = world.admit(2, EndpointFact::new(vt::OAK_BOAT));
        let mut graph = RidingGraph::new();
        seat(&mut graph, me, boat);
        {
            let source = world.source();
            let facts = ReplicaFacts::new(&world.registry, &source);
            assert!(facts.is_admitted(me) && facts.is_admitted(boat));
            assert_eq!(client_tick(&graph, me, &facts), TickEligibility::Passenger);
            assert_eq!(client_tick(&graph, boat, &facts), TickEligibility::Skip);
            assert_eq!(controlling(&graph, boat, &facts), Some(me));
            assert!(is_local_client_authoritative(&graph, boat, &facts));
            assert!(can_simulate_movement(&graph, boat, Side::Client, &facts));
        }
        let mut edit = world.store.edit();
        assert!(edit.set_ticking(ClientOccupant(boat), true));
        edit.commit();
        let source = world.source();
        let facts = ReplicaFacts::new(&world.registry, &source);
        assert_eq!(client_tick(&graph, boat, &facts), TickEligibility::Root);
        assert_eq!(client_tick(&graph, me, &facts), TickEligibility::Passenger);
    }

    #[test]
    fn a_nested_mount_answers_the_direct_vehicle_but_not_the_controlled_root() {
        let mut world = Replicas::new();
        let me = world.admit_local(1, player());
        let saddled = EndpointFact {
            saddled: true,
            ..mob(vt::HORSE)
        };
        let horse = world.admit(2, saddled);
        let zombie = world.admit(3, mob(vt::ZOMBIE));
        let mut graph = RidingGraph::new();
        seat(&mut graph, horse, zombie);
        seat(&mut graph, me, horse);
        let source = world.source();
        let facts = ReplicaFacts::new(&world.registry, &source);
        assert_eq!(controlling(&graph, horse, &facts), Some(me));
        assert_eq!(controlling(&graph, zombie, &facts), Some(horse));
        assert_eq!(direct_controlled_vehicle(&graph, me, &facts), Some(horse));
        assert_eq!(controlled_root(&graph, me, &facts), None);
        assert_eq!(
            direct_controlled_vehicle(&graph, horse, &facts),
            Some(zombie)
        );
        assert_eq!(controlled_root(&graph, horse, &facts), Some(zombie));
        assert!(is_client_authoritative(&graph, zombie, &facts));
        assert!(is_local_client_authoritative(&graph, zombie, &facts));
    }

    #[test]
    fn a_boat_with_a_mob_first_and_the_player_second_has_no_controller() {
        let mut world = Replicas::new();
        let me = world.admit_local(1, player());
        let chicken = world.admit(2, mob(vt::CHICKEN));
        let boat = world.admit(3, EndpointFact::new(vt::OAK_BOAT));
        let mut graph = RidingGraph::new();
        seat(&mut graph, chicken, boat);
        seat(&mut graph, me, boat);
        assert_eq!(graph.passengers_of(boat), [chicken, me]);
        let source = world.source();
        let facts = ReplicaFacts::new(&world.registry, &source);
        assert_eq!(controlling(&graph, boat, &facts), None);
        assert_eq!(direct_controlled_vehicle(&graph, me, &facts), None);
        assert_eq!(controlled_root(&graph, me, &facts), None);
        assert!(!can_simulate_movement(&graph, boat, Side::Client, &facts));
        assert!(!is_client_authoritative(&graph, boat, &facts));
        assert!(can_simulate_movement(&graph, me, Side::Client, &facts));
    }

    #[test]
    fn a_viewed_level_never_ticks_a_replica_that_the_own_level_would() {
        let mut store = Store::new(LevelLives::default().open(LevelKey::OVERWORLD));
        let root = spawn_replica(&mut store, 1, vt::ZOMBIE, true);
        let rider = spawn_replica(&mut store, 2, vt::CHICKEN, true);
        let removed = spawn_replica(&mut store, 3, vt::ZOMBIE, true);
        let unknown = key(900);
        let mut edit = store.edit();
        edit.remove(removed, RemovalReason::Discarded);
        edit.commit();
        let entries = [
            (1, root, EndpointFact::new(vt::ZOMBIE)),
            (2, rider, EndpointFact::new(vt::CHICKEN)),
            (3, removed, EndpointFact::new(vt::ZOMBIE)),
        ];
        let mut serials = ReplicaSerials::default();
        let mut active = ReplicaRegistry::new(active_binding());
        let mut viewed = ReplicaRegistry::new(binding(ViewRole::Viewed(0), 1, LevelKey::NETHER));
        let mut table = EndpointFactTable::new();
        for (raw, replica_key, fact) in entries {
            active.attach(&mut serials, wire(raw), replica_key);
            viewed.attach(&mut serials, wire(raw), replica_key);
            assert!(table.insert_wire(wire(raw), replica_key, fact).is_none());
        }
        let mut graph = RidingGraph::new();
        seat(&mut graph, rider, root);
        let source = LiveReplicaFactSource::new(store.view(), &table, false);
        let frozen_source = LiveReplicaFactSource::new(store.view(), &table, true);
        let own = ReplicaFacts::new(&active, &source);
        let far = ReplicaFacts::new(&viewed, &source);
        let frozen = ReplicaFacts::new(&active, &frozen_source);
        assert_eq!(client_tick(&graph, root, &own), TickEligibility::Root);
        assert_eq!(client_tick(&graph, rider, &own), TickEligibility::Passenger);
        for skipped in [removed, unknown] {
            assert_eq!(client_tick(&graph, skipped, &own), TickEligibility::Skip);
        }
        assert_eq!(client_tick(&graph, root, &frozen), TickEligibility::Skip);
        assert_eq!(
            client_tick(&graph, rider, &frozen),
            TickEligibility::Passenger
        );
        assert!(far.is_admitted(root) && far.is_admitted(rider));
        assert_eq!(far.membership(root), Membership::Listed);
        for every in [root, rider, removed, unknown] {
            assert_eq!(client_tick(&graph, every, &far), TickEligibility::Skip);
        }
    }

    #[test]
    fn an_unadmitted_key_reads_as_gone_and_removed_even_when_an_external_table_holds_it() {
        let mut serials = ReplicaSerials::default();
        let mut registry = ReplicaRegistry::new(active_binding());
        let mut table = EndpointFactTable::new();
        let mut store = Store::new(LevelLives::default().open(LevelKey::OVERWORLD));
        let dying = mob(vt::ZOMBIE);
        let [never, detached, replaced, admitted] =
            [1, 2, 3, 4].map(|raw| spawn_replica(&mut store, raw, vt::ZOMBIE, true));
        for zombie in [never, detached, replaced, admitted] {
            set_health(&mut store, zombie, 0.0);
        }
        let absent = key(900);
        assert!(table.insert_wire(wire(1), never, dying).is_none());
        let (id, _) = registry.attach(&mut serials, wire(2), detached);
        assert!(table.insert(id, detached, dying).is_none());
        assert_eq!(registry.detach(wire(2)), Some(id));
        let (old, _) = registry.attach(&mut serials, wire(3), replaced);
        assert!(table.insert(old, replaced, dying).is_none());
        let (_, retired) = registry.attach(&mut serials, wire(3), replaced);
        assert_eq!(retired, Some(old));
        let (id, _) = registry.attach(&mut serials, wire(4), admitted);
        assert!(table.insert(id, admitted, dying).is_none());
        let graph = RidingGraph::<EntityKey>::new();
        let source = LiveReplicaFactSource::new(store.view(), &table, false);
        let facts = ReplicaFacts::new(&registry, &source);
        for unadmitted in [never, detached, replaced, absent] {
            assert!(!facts.is_admitted(unadmitted));
            assert_eq!(facts.membership(unadmitted), Membership::Gone);
            assert!(facts.removed(unadmitted));
            assert!(!facts.dead_or_dying(unadmitted) && !facts.is_mob(unadmitted));
            assert_eq!(
                client_tick(&graph, unadmitted, &facts),
                TickEligibility::Skip
            );
        }
        assert!(facts.is_admitted(admitted));
        assert_eq!(facts.membership(admitted), Membership::Ticking);
        assert!(!facts.removed(admitted));
        assert!(facts.dead_or_dying(admitted) && facts.is_mob(admitted));
    }

    fn spawn_replica(store: &mut Store, raw: u32, kind: EntityTypeKey, ticking: bool) -> EntityKey {
        let pos = Vec3::new(0.0, 64.0, 0.0);
        let base = EntityBase::new(wire(raw), kind, [0, 0, 0, raw as i32], pos, DEFAULT_MAX_AIR);
        let bounds = Aabb::new(pos, pos.add_vector(Vec3::new(1.0, 1.0, 1.0)));
        store
            .edit()
            .spawn(base, ColdBase::new(), bounds, ticking)
            .expect("spawn")
    }

    fn set_health(store: &mut Store, replica: EntityKey, health: f32) {
        let mut edit = store.edit();
        let mut synced = edit
            .synced(ClientOccupant(replica))
            .expect("a live replica");
        let mut view = synced.view::<LivingEntityC>().expect("a living replica");
        assert_eq!(
            view.set(LivingEntityC::DATA_HEALTH_ID, health),
            Changed::Changed
        );
    }

    #[test]
    fn two_dragons_of_one_kind_get_different_movement_on_the_client() {
        let mut store = Store::new(LevelLives::default().open(LevelKey::END));
        let mut serials = ReplicaSerials::default();
        let mut registry = ReplicaRegistry::new(binding(ViewRole::Active, 1, LevelKey::END));
        let dying = spawn_replica(&mut store, 1, vt::ENDER_DRAGON, false);
        let alive = spawn_replica(&mut store, 2, vt::ENDER_DRAGON, false);
        let unadmitted = spawn_replica(&mut store, 3, vt::ENDER_DRAGON, false);
        for (raw, replica) in [(1, dying), (2, alive)] {
            let (_, retired) = registry.attach(&mut serials, wire(raw), replica);
            assert_eq!(retired, None);
        }
        for dragon in [dying, alive, unadmitted] {
            assert!(matches!(store.body(dragon), Some(FamilyBody::Dragon(_))));
        }
        set_health(&mut store, dying, 0.0);
        set_health(&mut store, alive, 200.0);
        set_health(&mut store, unadmitted, 0.0);
        let spec = kind_spec(vt::ENDER_DRAGON).expect("the generated catalogue lists the dragon");
        let graph = RidingGraph::<EntityKey>::new();
        {
            let source = ClientStoreFactSource::new(store.view());
            let facts = ReplicaFacts::new(&registry, &source);
            assert!(facts.is_admitted(dying) && facts.is_admitted(alive));
            for dragon in [dying, alive] {
                assert_eq!(facts.kind(dragon), vt::ENDER_DRAGON);
                assert_eq!(facts.move_sim_rule(dragon), spec.traits.move_sim);
            }
            assert!(facts.dead_or_dying(dying) && !facts.dead_or_dying(alive));
            assert_eq!(move_sim(dying, &facts), MoveSim::ServerAndClient);
            assert_eq!(move_sim(alive, &facts), MoveSim::AuthoritativeSide);
            assert!(can_simulate_movement(&graph, dying, Side::Client, &facts));
            assert!(!can_simulate_movement(&graph, alive, Side::Client, &facts));
            assert!(!facts.is_admitted(unadmitted));
            assert!(!facts.dead_or_dying(unadmitted));
            assert_eq!(facts.membership(unadmitted), Membership::Gone);
            assert!(facts.removed(unadmitted));
        }
        set_health(&mut store, alive, 0.0);
        let source = ClientStoreFactSource::new(store.view());
        let facts = ReplicaFacts::new(&registry, &source);
        assert!(can_simulate_movement(&graph, alive, Side::Client, &facts));
    }
}
